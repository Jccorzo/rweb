//! Picking: a bounding volume hierarchy over a triangle mesh, and ray hits with the triangle
//! and its barycentric coordinates.
//!
//! [`Bvh::build`] splits at the median centroid along the longest axis (so the tree is
//! balanced whatever the geometry, depth about `log2(n)`), with up to [`LEAF_SIZE`]
//! triangles per leaf. [`Bvh::intersect`] walks it front to back with an explicit stack and
//! returns the nearest hit; [`intersect_brute`] is the same answer by testing every triangle,
//! for tests. Triangles are two-sided. Indices out of range and degenerate triangles are
//! skipped, never a panic.

use glam::Vec3;

use crate::camera::Ray;

/// Triangles per leaf, at most.
pub const LEAF_SIZE: usize = 4;

/// A hit: which triangle, how far along the ray, and where on the triangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// The triangle (index of its first index divided by 3).
    pub triangle: u32,
    /// Distance along the ray (the ray's direction is unit length).
    pub t: f32,
    /// Weights of the triangle's three vertices, summing to 1.
    pub barycentric: [f32; 3],
}

/// An axis-aligned box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    /// Smallest corner.
    pub min: Vec3,
    /// Largest corner.
    pub max: Vec3,
}

impl Aabb {
    /// The empty box (grows from nothing).
    pub const EMPTY: Self = Self {
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
    };

    /// Grown to hold `p`.
    pub fn grow(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    /// Grown to hold `b`.
    pub fn union(&mut self, b: &Aabb) {
        self.min = self.min.min(b.min);
        self.max = self.max.max(b.max);
    }

    /// Whether it holds nothing.
    pub fn is_empty(&self) -> bool {
        self.min.x > self.max.x
    }

    /// The entry distance of `ray` (with `inv` its inverse direction), if it hits within
    /// `t_max`.
    pub fn hit(&self, ray: &Ray, inv: Vec3, t_max: f32) -> Option<f32> {
        let t1 = (self.min - ray.origin) * inv;
        let t2 = (self.max - ray.origin) * inv;
        let tmin = t1.min(t2);
        let tmax = t1.max(t2);
        let enter = tmin.x.max(tmin.y).max(tmin.z).max(0.0);
        let exit = tmax.x.min(tmax.y).min(tmax.z).min(t_max);
        (enter <= exit).then_some(enter)
    }

    /// The box transformed by `m` (the box around the eight transformed corners).
    pub fn transformed(&self, m: &glam::Mat4) -> Self {
        let mut out = Self::EMPTY;
        if self.is_empty() {
            return out;
        }
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { self.min.x } else { self.max.x },
                if i & 2 == 0 { self.min.y } else { self.max.y },
                if i & 4 == 0 { self.min.z } else { self.max.z },
            );
            out.grow(m.transform_point3(c));
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb,
    /// For a leaf, the first triangle in `order`; for an inner node, the right child (the
    /// left child is the next node).
    index: u32,
    /// Triangles in a leaf; 0 for an inner node.
    count: u32,
}

/// A bounding volume hierarchy over one mesh's triangles. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct Bvh {
    nodes: Vec<Node>,
    order: Vec<u32>,
}

fn tri(positions: &[[f32; 3]], indices: &[u32], t: u32) -> Option<[Vec3; 3]> {
    let i = t as usize * 3;
    let get = |k: usize| {
        let ix = *indices.get(i + k)? as usize;
        positions.get(ix).map(|p| Vec3::from(*p))
    };
    let v = [get(0)?, get(1)?, get(2)?];
    v.iter().all(|p| p.is_finite()).then_some(v)
}

impl Bvh {
    /// The tree over triangles `indices` (three per triangle) into `positions`.
    pub fn build(positions: &[[f32; 3]], indices: &[u32]) -> Self {
        let n = indices.len() / 3;
        let mut items: Vec<(u32, Aabb, Vec3)> = Vec::with_capacity(n);
        for t in 0..n as u32 {
            if let Some(v) = tri(positions, indices, t) {
                let mut b = Aabb::EMPTY;
                for p in v {
                    b.grow(p);
                }
                items.push((t, b, (b.min + b.max) * 0.5));
            }
        }
        let mut nodes = Vec::with_capacity(2 * items.len() / LEAF_SIZE + 1);
        if !items.is_empty() {
            Self::split(&mut nodes, &mut items, 0);
        }
        let order = items.iter().map(|(t, _, _)| *t).collect();
        Self { nodes, order }
    }

    /// Builds the subtree over `items` (which start at `offset` in the final order) and
    /// returns its node index. Depth is about `log2(n)`: the split is at the median.
    fn split(nodes: &mut Vec<Node>, items: &mut [(u32, Aabb, Vec3)], offset: usize) -> usize {
        let mut bounds = Aabb::EMPTY;
        let mut centroids = Aabb::EMPTY;
        for (_, b, c) in items.iter() {
            bounds.union(b);
            centroids.grow(*c);
        }
        let me = nodes.len();
        nodes.push(Node {
            bounds,
            index: offset as u32,
            count: items.len() as u32,
        });
        if items.len() <= LEAF_SIZE {
            return me;
        }
        let extent = centroids.max - centroids.min;
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0
        } else if extent.y >= extent.z {
            1
        } else {
            2
        };
        let mid = items.len() / 2;
        items.select_nth_unstable_by(mid, |a, b| a.2[axis].total_cmp(&b.2[axis]));
        let (left, right) = items.split_at_mut(mid);
        Self::split(nodes, left, offset);
        let r = Self::split(nodes, right, offset + mid);
        nodes[me].index = r as u32;
        nodes[me].count = 0;
        me
    }

    /// The bounds of everything in it.
    pub fn bounds(&self) -> Aabb {
        self.nodes.first().map_or(Aabb::EMPTY, |n| n.bounds)
    }

    /// Nodes in the tree.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The nearest hit of `ray` within `t_max`, over the same `positions` and `indices` the
    /// tree was built from.
    pub fn intersect(
        &self,
        positions: &[[f32; 3]],
        indices: &[u32],
        ray: &Ray,
        t_max: f32,
    ) -> Option<Hit> {
        let root = self.nodes.first()?;
        let inv = ray.dir.recip();
        let mut best: Option<Hit> = None;
        let mut limit = t_max;
        root.bounds.hit(ray, inv, limit)?;
        let mut stack: Vec<u32> = Vec::with_capacity(64);
        stack.push(0);
        while let Some(i) = stack.pop() {
            let node = self.nodes[i as usize];
            if node.bounds.hit(ray, inv, limit).is_none() {
                continue;
            }
            if node.count > 0 {
                let first = node.index as usize;
                for &t in &self.order[first..first + node.count as usize] {
                    if let Some(h) = hit_triangle(positions, indices, t, ray)
                        && h.t <= limit
                        && best.is_none_or(|b| h.t < b.t || (h.t == b.t && h.triangle < b.triangle))
                    {
                        limit = h.t;
                        best = Some(h);
                    }
                }
            } else {
                let left = i + 1;
                let right = node.index;
                let dl = self.nodes[left as usize].bounds.hit(ray, inv, limit);
                let dr = self.nodes[right as usize].bounds.hit(ray, inv, limit);
                // Push the farther child first, so the nearer is visited first.
                match (dl, dr) {
                    (Some(a), Some(b)) if a <= b => {
                        stack.push(right);
                        stack.push(left);
                    }
                    (Some(_), Some(_)) => {
                        stack.push(left);
                        stack.push(right);
                    }
                    (Some(_), None) => stack.push(left),
                    (None, Some(_)) => stack.push(right),
                    (None, None) => {}
                }
            }
        }
        best
    }
}

/// The nearest hit of `ray` by testing every triangle (ties go to the lower triangle index).
pub fn intersect_brute(positions: &[[f32; 3]], indices: &[u32], ray: &Ray) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    for t in 0..(indices.len() / 3) as u32 {
        if let Some(h) = hit_triangle(positions, indices, t, ray)
            && best.is_none_or(|b| h.t < b.t)
        {
            best = Some(h);
        }
    }
    best
}

/// Möller–Trumbore, two-sided.
pub fn hit_triangle(positions: &[[f32; 3]], indices: &[u32], t: u32, ray: &Ray) -> Option<Hit> {
    let [a, b, c] = tri(positions, indices, t)?;
    let e1 = b - a;
    let e2 = c - a;
    let p = ray.dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = ray.origin - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = ray.dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let dist = e2.dot(q) * inv;
    (dist >= 0.0 && dist.is_finite()).then_some(Hit {
        triangle: t,
        t: dist,
        barycentric: [1.0 - u - v, u, v],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_hits_the_nearer_of_two_quads() {
        // Two unit quads facing +z at z = 0 and z = -1.
        let positions = [
            [-1.0, -1.0, 0.0],
            [1.0, -1.0, 0.0],
            [1.0, 1.0, 0.0],
            [-1.0, 1.0, 0.0],
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [-1.0, 1.0, -1.0],
        ];
        let indices = [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        let bvh = Bvh::build(&positions, &indices);
        let ray = Ray {
            origin: Vec3::new(0.5, -0.25, 5.0),
            dir: Vec3::NEG_Z,
        };
        let h = bvh
            .intersect(&positions, &indices, &ray, f32::INFINITY)
            .unwrap();
        assert!(h.triangle < 2);
        assert!((h.t - 5.0).abs() < 1e-5);
        let w = h.barycentric;
        assert!((w[0] + w[1] + w[2] - 1.0).abs() < 1e-5);
        let hit_point = ray.origin + ray.dir * h.t;
        let [a, b, c] = tri(&positions, &indices, h.triangle).unwrap();
        assert!((a * w[0] + b * w[1] + c * w[2] - hit_point).length() < 1e-5);
        // Missing, and a bad index, are not panics.
        let away = Ray {
            origin: Vec3::new(5.0, 5.0, 5.0),
            dir: Vec3::Z,
        };
        assert!(
            bvh.intersect(&positions, &indices, &away, f32::INFINITY)
                .is_none()
        );
        let bad = Bvh::build(&positions, &[0, 1, 99]);
        assert!(bad.bounds().is_empty());
    }
}
