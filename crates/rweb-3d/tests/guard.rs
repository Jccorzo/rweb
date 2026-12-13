//! The WGSL gate: what passes, what is refused and where, and that hostile input never takes
//! the host down.

use proptest::prelude::*;
use rweb_3d::wgsl_guard::{ShaderErrorKind, ShaderPolicy, SourcePos, guard, guard_bytes};

const OK: &str = "\
@fragment
fn main(@builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let t = rweb.time;
    return vec4<f32>(uv, 0.5 + 0.5 * sin(t), 1.0);
}
";

fn policy() -> ShaderPolicy {
    ShaderPolicy::DEFAULT
}

fn refused(src: &str) -> rweb_3d::wgsl_guard::ShaderError {
    match guard(src, &policy()) {
        Ok(_) => panic!("accepted:\n{src}"),
        Err(e) => e,
    }
}

#[test]
fn a_plain_canvas_shader_passes() {
    let g = guard(OK, &policy()).unwrap();
    assert_eq!(g.entry_point(), "main");
    assert!(g.cost() > 0 && g.cost() < 100, "{}", g.cost());
}

#[test]
fn bounded_for_loops_pass_and_their_trips_multiply_the_cost() {
    let one = guard(
        "@fragment fn main() -> @location(0) vec4<f32> {
            var acc = 0.0;
            for (var i = 0; i < 10; i++) { acc += 0.1; }
            return vec4<f32>(acc);
        }",
        &policy(),
    )
    .unwrap();
    let nested = guard(
        "@fragment fn main() -> @location(0) vec4<f32> {
            var acc = 0.0;
            for (var i = 0; i < 10; i++) {
                for (var j = 0u; j <= 9u; j += 1u) { acc += 0.1; }
            }
            return vec4<f32>(acc);
        }",
        &policy(),
    )
    .unwrap();
    assert!(
        nested.cost() > 8 * one.cost(),
        "{} vs {}",
        nested.cost(),
        one.cost()
    );
    // Counting down, with a named constant bound and a step of 3.
    guard(
        "const N: i32 = 30;
        @fragment fn main() -> @location(0) vec4<f32> {
            var acc = 0.0;
            for (var i = N; i > 0; i -= 3) { acc += 0.1; }
            return vec4<f32>(acc);
        }",
        &policy(),
    )
    .unwrap();
}

#[test]
fn unbounded_or_unrecognized_loops_are_refused_at_the_loop() {
    for (src, line) in [
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  loop { }\n  return vec4<f32>(1.0);\n}",
            2,
        ),
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  var i = 0;\n  while (i < 10) { i++; }\n  return vec4<f32>(1.0);\n}",
            3,
        ),
        // A bound read from the uniforms is not constant.
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  var a = 0.0;\n  for (var i = 0u; i < rweb.frame; i++) { a += 1.0; }\n  return vec4<f32>(a);\n}",
            3,
        ),
        // The body writes the counter.
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  var a = 0.0;\n  for (var i = 0; i < 10; i++) { i = 0; a += 1.0; }\n  return vec4<f32>(a);\n}",
            3,
        ),
        // `!=` may never end.
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  var a = 0.0;\n  for (var i = 0; i != 10; i += 3) { a += 1.0; }\n  return vec4<f32>(a);\n}",
            3,
        ),
        // Wraps around: `u32` counting down never goes below 0.
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  var a = 0.0;\n  for (var i = 10u; i >= 0u; i--) { a += 1.0; }\n  return vec4<f32>(a);\n}",
            3,
        ),
        // Too many trips.
        (
            "@fragment fn main() -> @location(0) vec4<f32> {\n  var a = 0.0;\n  for (var i = 0; i < 100000; i++) { a += 1.0; }\n  return vec4<f32>(a);\n}",
            3,
        ),
    ] {
        let e = refused(src);
        assert_eq!(e.kind, ShaderErrorKind::Policy, "{e}");
        assert_eq!(e.at.map(|p| p.line), Some(line), "{e}\n{src}");
    }
}

#[test]
fn the_cost_bound_refuses_nested_loops_that_multiply_past_it() {
    let src = "@fragment fn main() -> @location(0) vec4<f32> {
        var a = 0.0;
        for (var i = 0; i < 1000; i++) {
            for (var j = 0; j < 1000; j++) { a += sin(a); }
        }
        return vec4<f32>(a);
    }";
    let e = refused(src);
    assert_eq!(e.kind, ShaderErrorKind::Policy);
    assert!(e.message.contains("operations"), "{e}");
    // Calls count their callee's cost at each call site.
    let src = "fn heavy() -> f32 {
            var a = 0.0;
            for (var i = 0; i < 1000; i++) { a += sin(a); }
            return a;
        }
        @fragment fn main() -> @location(0) vec4<f32> {
            var a = 0.0;
            for (var i = 0; i < 100; i++) { a += heavy(); }
            return vec4<f32>(a);
        }";
    assert_eq!(refused(src).kind, ShaderErrorKind::Policy);
}

#[test]
fn the_interface_is_fixed() {
    let cases = [
        // No entry point.
        "fn f() -> f32 { return 1.0; }",
        // A vertex shader.
        "@vertex fn main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }",
        // Two entry points.
        "@fragment fn a() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }\n@fragment fn b() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
        // A compute shader.
        "@compute @workgroup_size(1) fn main() { }",
        // Another input.
        "@fragment fn main(@location(1) x: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
        // Wrong output.
        "@fragment fn main() -> @location(0) vec2<f32> { return vec2<f32>(0.0); }",
        // A texture binding.
        "@group(0) @binding(1) var t: texture_2d<f32>;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
        // A storage buffer.
        "@group(1) @binding(0) var<storage, read_write> b: array<f32, 4>;\n@fragment fn main() -> @location(0) vec4<f32> { b[0] = 1.0; return vec4<f32>(0.0); }",
    ];
    for src in cases {
        let e = refused(src);
        assert!(
            matches!(
                e.kind,
                ShaderErrorKind::Interface | ShaderErrorKind::Invalid
            ),
            "{e}\n{src}"
        );
    }
}

#[test]
fn errors_point_into_the_page_source_not_the_prelude() {
    let e =
        refused("@fragment fn main() -> @location(0) vec4<f32> {\n    return vec4<f32>(nope);\n}");
    assert_eq!(e.kind, ShaderErrorKind::Syntax, "{e}");
    assert_eq!(
        e.at,
        Some(SourcePos {
            line: 2,
            column: 22
        }),
        "{e}"
    );
    assert!(e.to_string().starts_with("shader:2:22: "), "{e}");
    // Redefining the prelude's names is an error in the page.
    let e = refused(
        "struct Rweb { x: f32 }\n@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
    );
    assert_eq!(e.at.map(|p| p.line), Some(1), "{e}");
}

#[test]
fn sizes_and_resources_are_bounded() {
    // A huge private array.
    let e = refused(
        "var<private> big: array<vec4<f32>, 4096>;\n@fragment fn main() -> @location(0) vec4<f32> { return big[0]; }",
    );
    assert_eq!(e.kind, ShaderErrorKind::Policy, "{e}");
    // Too many elements.
    let e = refused(
        "@fragment fn main() -> @location(0) vec4<f32> { var a: array<f32, 100000>; return vec4<f32>(a[0]); }",
    );
    assert_eq!(e.kind, ShaderErrorKind::Policy, "{e}");
    // Overrides.
    let e = refused(
        "override k: f32 = 1.0;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(k); }",
    );
    assert_eq!(e.kind, ShaderErrorKind::Policy, "{e}");
    // Workgroup memory.
    let e = refused(
        "var<workgroup> w: f32;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
    );
    assert!(
        matches!(
            e.kind,
            ShaderErrorKind::Interface | ShaderErrorKind::Invalid
        ),
        "{e}"
    );
    // Extensions beyond the minimal capabilities.
    let e = refused(
        "enable f16;\n@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }",
    );
    assert!(
        matches!(e.kind, ShaderErrorKind::Invalid | ShaderErrorKind::Syntax),
        "{e}"
    );
}

#[test]
fn nasty_inputs_are_refused_without_harm() {
    let p = policy();
    // Deep nesting of every bracket kind, far past any parser's stack.
    for (open, close) in [("(", ")"), ("[", "]"), ("{", "}")] {
        let src = format!(
            "@fragment fn main() -> @location(0) vec4<f32> {{ let x = {}1.0{}; return vec4<f32>(x); }}",
            open.repeat(100_000),
            close.repeat(100_000)
        );
        let e = guard(&src, &p.with_max_source_bytes(1 << 20)).unwrap_err();
        assert_eq!(e.kind, ShaderErrorKind::TooDeep, "{open}");
    }
    // Nesting just under the bound parses or fails normally.
    let depth = p.max_nesting - 2;
    let src = format!(
        "@fragment fn main() -> @location(0) vec4<f32> {{ let x = {}1.0{}; return vec4<f32>(x); }}",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    guard(&src, &p).unwrap();
    // Long operator runs.
    let src = format!(
        "@fragment fn main() -> @location(0) vec4<f32> {{ let x = {}1.0; return vec4<f32>(x); }}",
        "- ".repeat(10_000)
    );
    assert_eq!(
        guard(&src, &p.with_max_source_bytes(1 << 20))
            .unwrap_err()
            .kind,
        ShaderErrorKind::TooDeep
    );
    // Template nesting (`<` is not counted by the text scan; naga's own limit and the guard's
    // stack hold).
    let src = format!(
        "@fragment fn main() -> @location(0) vec4<f32> {{ var a: {}f32{}; return vec4<f32>(0.0); }}",
        "array<".repeat(2_000),
        ", 1>".repeat(2_000)
    );
    assert!(guard(&src, &p.with_max_source_bytes(1 << 20)).is_err());
    // Recursion is not WGSL.
    let e = refused(
        "fn f(x: f32) -> f32 { return f(x); }\n@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(f(1.0)); }",
    );
    assert!(
        matches!(e.kind, ShaderErrorKind::Syntax | ShaderErrorKind::Invalid),
        "{e}"
    );
    // Enormous constants.
    for lit in [
        "1e999999",
        "99999999999999999999999999999999999",
        "0x7fffffffffffffffffffffffffff",
        "-2147483649i",
        "4294967296u",
    ] {
        let src = format!(
            "@fragment fn main() -> @location(0) vec4<f32> {{ let x: i32 = {lit}; return vec4<f32>(f32(x)); }}"
        );
        assert!(guard(&src, &p).is_err(), "{lit}");
    }
    // A megabyte of comments is over the size bound before anything parses it.
    let src = format!("{}\n{OK}", "// comment\n".repeat(100_000));
    assert_eq!(guard(&src, &p).unwrap_err().kind, ShaderErrorKind::TooLarge);
    let src = format!("/* {} */\n{OK}", "(".repeat(70_000));
    assert_eq!(guard(&src, &p).unwrap_err().kind, ShaderErrorKind::TooLarge);
    // Under the bound, comments full of brackets do not count as nesting.
    let src = format!("/* {} /* nested */ */\n{OK}", "(".repeat(1000));
    guard(&src, &p).unwrap();
    // Invalid UTF-8 is located where it starts.
    let mut bytes = b"@fragment\nfn ma".to_vec();
    bytes.extend([0xE2, 0x82]);
    bytes.extend(b"in() {}");
    let e = guard_bytes(&bytes, &p).unwrap_err();
    assert_eq!(e.kind, ShaderErrorKind::InvalidText);
    assert_eq!(e.at, Some(SourcePos { line: 2, column: 6 }));
    // NULs and control characters.
    assert!(guard("@fragment\0 fn main() {}", &p).is_err());
    assert!(guard("", &p).is_err());
}

const FRAGMENTS: &[&str] = &[
    "@fragment",
    "fn",
    "main",
    "(",
    ")",
    "{",
    "}",
    "->",
    "@location(0)",
    "vec4<f32>",
    "return",
    "let",
    "var",
    "for",
    "loop",
    "while",
    "if",
    "else",
    "break",
    "continue",
    ";",
    ",",
    "=",
    "+",
    "-",
    "*",
    "/",
    "<",
    ">",
    "1.0",
    "0",
    "1u",
    "i",
    "i++",
    "rweb.time",
    "sin",
    "array<f32, 4>",
    "struct",
    "S",
    ":",
    "f32",
    "u32",
    "i32",
    "@builtin(position)",
    "pos",
    "&",
    "ptr<function, f32>",
    "switch",
    "case",
    "default",
    "discard",
    "const",
    "override",
    "alias",
    "/*",
    "*/",
    "//",
    "\n",
];

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

    /// Arbitrary bytes: refused or accepted, never a panic.
    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = guard_bytes(&bytes, &ShaderPolicy::DEFAULT);
    }

    /// Token soup built from WGSL's own vocabulary reaches deeper into the parser.
    #[test]
    fn token_soup_never_panics(tokens in proptest::collection::vec(0..FRAGMENTS.len(), 0..200)) {
        let src: Vec<&str> = tokens.iter().map(|&i| FRAGMENTS[i]).collect();
        let _ = guard(&src.join(" "), &ShaderPolicy::DEFAULT);
    }

    /// A valid shader with a span replaced by random tokens.
    #[test]
    fn mutated_shaders_never_panic(
        at in 0usize..OK.len(),
        len in 0usize..20,
        tokens in proptest::collection::vec(0..FRAGMENTS.len(), 0..8),
    ) {
        let mut at = at;
        while !OK.is_char_boundary(at) { at -= 1; }
        let mut end = (at + len).min(OK.len());
        while !OK.is_char_boundary(end) { end -= 1; }
        let insert: Vec<&str> = tokens.iter().map(|&i| FRAGMENTS[i]).collect();
        let src = format!("{}{}{}", &OK[..at], insert.join(" "), &OK[end..]);
        let _ = guard(&src, &ShaderPolicy::DEFAULT);
    }

    /// Loops with random constants: accepted exactly when the real trip count is in bounds.
    #[test]
    fn loop_trip_counts_are_exact(start in -50i32..50, bound in -50i32..50, step in 1i32..5, up in any::<bool>(), le in any::<bool>()) {
        let (cmp, upd) = match (up, le) {
            (true, false) => ("<", "+="),
            (true, true) => ("<=", "+="),
            (false, false) => (">", "-="),
            (false, true) => (">=", "-="),
        };
        let src = format!(
            "@fragment fn main() -> @location(0) vec4<f32> {{ var a = 0.0; for (var i = {start}; i {cmp} {bound}; i {upd} {step}) {{ a += 1.0; }} return vec4<f32>(a); }}"
        );
        let policy = ShaderPolicy::DEFAULT.with_max_loop_trips(20);
        let mut trips = 0;
        let mut i = start;
        while match cmp { "<" => i < bound, "<=" => i <= bound, ">" => i > bound, _ => i >= bound } {
            trips += 1;
            i = if up { i + step } else { i - step };
        }
        let r = guard(&src, &policy);
        prop_assert_eq!(r.is_ok(), trips <= 20, "{} trips: {:?}", trips, r.err());
    }
}
