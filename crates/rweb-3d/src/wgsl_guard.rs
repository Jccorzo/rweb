//! The gate for untrusted WGSL: what a page's shader must pass before it reaches a GPU.
//!
//! A page's shader canvas is a WGSL fragment shader, written by whoever wrote the page. It is
//! hostile input to three things: naga's parser, naga's validator, and the GPU. [`guard`]
//! checks it in this order, and stops at the first failure with a [`ShaderError`] that says
//! where in the page's source the problem is:
//!
//! 1. **Text.** At most [`ShaderPolicy::max_source_bytes`]; bracket nesting and runs of prefix
//!    operators are bounded by a scan that does not recurse, so the recursive parser never sees
//!    input deep enough to exhaust its stack.
//! 2. **Parse and validate**, with naga's WGSL front end and its validator with every
//!    validation flag and the default (minimal) capability set. On native targets this runs on
//!    a dedicated thread with a large stack, and a panic inside naga is caught at that thread's
//!    join and reported as [`ShaderErrorKind::Internal`]; the host never unwinds through it.
//! 3. **Interface.** The page writes one `@fragment` entry point; rweb prepends [`PRELUDE`],
//!    which declares the only binding a shader gets (`rweb`, the [`ShaderUniforms`] at group 0,
//!    binding 0). The entry point may take `@builtin(position) vec4<f32>` and
//!    `@location(0) vec2<f32>` (the surface coordinate in `0..1`, origin top left) and must
//!    return `@location(0) vec4<f32>`. No other resource, stage or binding is accepted, so the
//!    shader always fits the renderer's one fixed pipeline layout.
//! 4. **Policy**, on the validated module, because validation alone does not bound cost:
//!    counts of functions, constants, locals and expressions; sizes of types, arrays, private
//!    and local memory; no `override`s, atomics, barriers, textures, storage or workgroup
//!    memory, subgroup or ray-query operations; and a static **cost bound**. Every loop must be
//!    a `for` loop over an integer counter with a constant start, a constant bound
//!    (`<`, `<=`, `>`, `>=`) and a constant step, whose counter nothing else writes; its trip
//!    count is computed exactly (with the counter type's wrapping) and must be at most
//!    [`ShaderPolicy::max_loop_trips`]. WGSL has no recursion (the validator refuses it), so
//!    with loops bounded every invocation runs a bounded number of operations: the guard adds
//!    them up (calls included, loops multiplied by their trip counts) and refuses a shader
//!    whose bound exceeds [`ShaderPolicy::max_cost`].
//!
//! What this does **not** guarantee: the cost bound counts IR operations, not time (a
//! transcendental function costs more than an addition on real hardware, and the bound is per
//! pixel, so a large canvas multiplies it); drivers compile the shader with their own
//! compilers, which may have bugs of their own; and floating-point results are whatever the
//! GPU computes. The renderer limits the damage at run time: the canvas has a bounded pixel
//! count, renders only when asked, and on the fallback presentation path runs on rweb's own
//! device, so a device lost to a driver timeout is that device's state, not the window's.
//!
//! On `wasm32` there are no threads: the text checks and naga's own recursion limit are what
//! bound the parser's stack there, and a panic aborts the module.

use std::fmt;
use std::ops::Range;

use naga::front::wgsl;
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{
    AddressSpace, ArraySize, BinaryOperator, Binding, Block, BuiltIn, Expression, Function, Handle,
    Literal, LocalVariable, Module, ScalarKind, Span, Statement, TypeInner, VectorSize,
};

/// What rweb prepends to every page shader: the uniform block and its one binding.
pub const PRELUDE: &str = "struct Rweb { resolution: vec2<f32>, pointer: vec2<f32>, time: f32, frame: u32, pointer_down: u32, reserved: u32, params: array<vec4<f32>, 4> }\n@group(0) @binding(0) var<uniform> rweb: Rweb;\n";

/// The uniform block a page shader sees as `rweb`, byte for byte (96 bytes, `std140`-like
/// WGSL uniform layout).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShaderUniforms {
    /// The canvas size in physical pixels.
    pub resolution: [f32; 2],
    /// The pointer position in physical pixels from the top left, or `[-1, -1]` outside.
    pub pointer: [f32; 2],
    /// Seconds, as the embedder supplies them (the core has no clock).
    pub time: f32,
    /// Frames rendered so far.
    pub frame: u32,
    /// 1 while the primary button is down over the canvas.
    pub pointer_down: u32,
    /// Reserved, 0.
    pub reserved: u32,
    /// Four values the page passes in.
    pub params: [[f32; 4]; 4],
}

impl ShaderUniforms {
    /// The block's size in bytes.
    pub const BYTES: usize = 96;

    /// The block as the bytes the shader reads (little-endian, WGSL layout).
    pub fn to_bytes(&self) -> [u8; Self::BYTES] {
        let mut out = [0u8; Self::BYTES];
        let mut put = |at: usize, b: [u8; 4]| out[at..at + 4].copy_from_slice(&b);
        put(0, self.resolution[0].to_le_bytes());
        put(4, self.resolution[1].to_le_bytes());
        put(8, self.pointer[0].to_le_bytes());
        put(12, self.pointer[1].to_le_bytes());
        put(16, self.time.to_le_bytes());
        put(20, self.frame.to_le_bytes());
        put(24, self.pointer_down.to_le_bytes());
        put(28, self.reserved.to_le_bytes());
        for (i, v) in self.params.iter().enumerate() {
            for (j, x) in v.iter().enumerate() {
                put(32 + i * 16 + j * 4, x.to_le_bytes());
            }
        }
        out
    }
}

/// The bounds [`guard`] enforces. [`ShaderPolicy::DEFAULT`] is what pages get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShaderPolicy {
    /// Largest source, bytes.
    pub max_source_bytes: usize,
    /// Deepest nesting of `(`, `[` and `{`.
    pub max_nesting: usize,
    /// Longest run of prefix operators (`-`, `!`, `~`, `*`, `&`).
    pub max_operator_run: usize,
    /// Most functions, the entry point included.
    pub max_functions: usize,
    /// Most module-scope constants.
    pub max_constants: usize,
    /// Most expressions in one function.
    pub max_expressions: usize,
    /// Most local variables in one function.
    pub max_locals: usize,
    /// Largest type, bytes.
    pub max_type_bytes: u32,
    /// Most elements of a fixed-size array.
    pub max_array_len: u32,
    /// Most bytes of `var<private>` globals, and of one function's locals.
    pub max_private_bytes: u32,
    /// Most iterations of one loop.
    pub max_loop_trips: u32,
    /// Most operations one invocation may run, by the static bound.
    pub max_cost: u64,
}

impl ShaderPolicy {
    /// 64 KiB of source, nesting 48, operator runs of 16, 32 functions, 256 constants, 8,192
    /// expressions and 256 locals per function, 16 KiB types and private memory, arrays of
    /// 4,096 elements, loops of 1,024 trips and 65,536 operations per invocation.
    pub const DEFAULT: Self = Self {
        max_source_bytes: 64 * 1024,
        max_nesting: 48,
        max_operator_run: 16,
        max_functions: 32,
        max_constants: 256,
        max_expressions: 8192,
        max_locals: 256,
        max_type_bytes: 16 * 1024,
        max_array_len: 4096,
        max_private_bytes: 16 * 1024,
        max_loop_trips: 1024,
        max_cost: 65_536,
    };

    /// With a different cost bound.
    #[must_use]
    pub const fn with_max_cost(mut self, n: u64) -> Self {
        self.max_cost = n;
        self
    }

    /// With a different loop trip bound.
    #[must_use]
    pub const fn with_max_loop_trips(mut self, n: u32) -> Self {
        self.max_loop_trips = n;
        self
    }

    /// With a different source size bound.
    #[must_use]
    pub const fn with_max_source_bytes(mut self, n: usize) -> Self {
        self.max_source_bytes = n;
        self
    }
}

impl Default for ShaderPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A position in the page's shader source: 1-based line, 1-based column in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourcePos {
    /// Line, from 1.
    pub line: u32,
    /// Column in characters, from 1.
    pub column: u32,
}

impl SourcePos {
    /// The position of byte `offset` in `src` (clamped to the end, and back to a character
    /// boundary).
    pub fn of(src: &str, offset: usize) -> Self {
        let mut offset = offset.min(src.len());
        while !src.is_char_boundary(offset) {
            offset -= 1;
        }
        let before = &src[..offset];
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let column = before[start..].chars().count() + 1;
        Self {
            line: u32::try_from(line).unwrap_or(u32::MAX),
            column: u32::try_from(column).unwrap_or(u32::MAX),
        }
    }
}

impl fmt::Display for SourcePos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// Which check refused a shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderErrorKind {
    /// Over the source size bound.
    TooLarge,
    /// The bytes are not UTF-8.
    InvalidText,
    /// Nesting or operator runs over their bounds.
    TooDeep,
    /// naga's parser refused it.
    Syntax,
    /// naga's validator refused it.
    Invalid,
    /// It does not match the canvas interface (entry point, inputs, output, bindings).
    Interface,
    /// rweb's policy refused it (a resource, an operation, a size, a loop, the cost bound).
    Policy,
    /// naga failed inside (a panic, or the check could not run); the shader is refused.
    Internal,
}

/// Why a shader was refused, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderError {
    /// Which check.
    pub kind: ShaderErrorKind,
    /// What is wrong.
    pub message: String,
    /// Where in the page's source, when known.
    pub at: Option<SourcePos>,
}

impl ShaderError {
    fn new(kind: ShaderErrorKind, message: impl Into<String>, at: Option<SourcePos>) -> Self {
        Self {
            kind,
            message: message.into(),
            at,
        }
    }
}

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.at {
            Some(at) => write!(f, "shader:{at}: {}", self.message),
            None => write!(f, "shader: {}", self.message),
        }
    }
}

impl std::error::Error for ShaderError {}

/// A shader that passed every check: the validated module (what the renderer compiles, so
/// nothing is parsed twice) and what the guard learned about it.
pub struct GuardedShader {
    module: Module,
    info: ModuleInfo,
    entry_point: String,
    cost: u64,
    source_hash: [u8; 32],
    reads_time: bool,
    reads_pointer: bool,
}

impl fmt::Debug for GuardedShader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuardedShader")
            .field("entry_point", &self.entry_point)
            .field("cost", &self.cost)
            .finish_non_exhaustive()
    }
}

impl GuardedShader {
    /// The validated module (prelude included).
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// The validator's analysis of it.
    pub fn info(&self) -> &ModuleInfo {
        &self.info
    }

    /// The fragment entry point's name.
    pub fn entry_point(&self) -> &str {
        &self.entry_point
    }

    /// The static bound on operations per invocation.
    pub fn cost(&self) -> u64 {
        self.cost
    }

    /// BLAKE3 of the page's source, to key compiled pipelines.
    pub fn source_hash(&self) -> [u8; 32] {
        self.source_hash
    }

    /// Whether it reads `rweb.time` or `rweb.frame` (so it changes every frame).
    pub fn reads_time(&self) -> bool {
        self.reads_time
    }

    /// Whether it reads `rweb.pointer` or `rweb.pointer_down`.
    pub fn reads_pointer(&self) -> bool {
        self.reads_pointer
    }
}

/// Which `rweb` fields `module` reads: (time or frame, pointer or pointer_down).
fn uniform_reads(module: &Module) -> (bool, bool) {
    let mut time = false;
    let mut ptr = false;
    let functions = module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|e| &e.function));
    let is_rweb = |f: &Function, h: Handle<Expression>| matches!(f.expressions[h], Expression::GlobalVariable(g) if g.index() == 0);
    for f in functions {
        for (_, e) in f.expressions.iter() {
            match *e {
                // The whole block loaded at once: assume it reads everything.
                Expression::Load { pointer } if is_rweb(f, pointer) => {
                    time = true;
                    ptr = true;
                }
                Expression::AccessIndex { base, index } if is_rweb(f, base) => match index {
                    // `time`, `frame`.
                    2 | 3 => time = true,
                    // `pointer`, `pointer_down`.
                    1 | 4 => ptr = true,
                    _ => {}
                },
                _ => {}
            }
        }
    }
    (time, ptr)
}

/// Checks `bytes` as a page shader: [`guard`] after a UTF-8 check that reports where the
/// first invalid sequence starts.
pub fn guard_bytes(bytes: &[u8], policy: &ShaderPolicy) -> Result<GuardedShader, ShaderError> {
    if bytes.len() > policy.max_source_bytes {
        return Err(too_large(bytes.len(), policy));
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => guard(s, policy),
        Err(e) => {
            let valid = std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default();
            Err(ShaderError::new(
                ShaderErrorKind::InvalidText,
                "the source is not UTF-8",
                Some(SourcePos::of(valid, valid.len())),
            ))
        }
    }
}

fn too_large(len: usize, policy: &ShaderPolicy) -> ShaderError {
    ShaderError::new(
        ShaderErrorKind::TooLarge,
        format!(
            "the source is {len} bytes; at most {} are allowed",
            policy.max_source_bytes
        ),
        None,
    )
}

/// Checks a page's shader source. See the module documentation for every step.
pub fn guard(source: &str, policy: &ShaderPolicy) -> Result<GuardedShader, ShaderError> {
    if source.len() > policy.max_source_bytes {
        return Err(too_large(source.len(), policy));
    }
    scan_text(source, policy)?;
    let page = source.to_owned();
    let (module, info) = contained(move || parse_and_validate(&page))
        .map_err(|m| ShaderError::new(ShaderErrorKind::Internal, m, None))??;
    let checked = Checker {
        module: &module,
        source,
        policy,
    }
    .run()?;
    let (reads_time, reads_pointer) = uniform_reads(&module);
    Ok(GuardedShader {
        reads_time,
        reads_pointer,
        entry_point: module.entry_points[0].name.clone(),
        module,
        info,
        cost: checked,
        source_hash: *blake3::hash(source.as_bytes()).as_bytes(),
    })
}

/// The stack naga gets on native targets: far more than its recursion limit can use.
#[cfg(not(target_arch = "wasm32"))]
const GUARD_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Runs `f` where a panic or deep recursion in it cannot take the host down: on its own thread
/// with a large stack, the panic caught at the join.
#[cfg(not(target_arch = "wasm32"))]
fn contained<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let handle = std::thread::Builder::new()
        .name("rweb-wgsl-guard".into())
        .stack_size(GUARD_STACK_BYTES)
        .spawn(f)
        .map_err(|e| format!("the shader check could not start: {e}"))?;
    handle.join().map_err(|panic| {
        let what = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        format!("the shader compiler failed on this input ({what}); it is refused")
    })
}

#[cfg(target_arch = "wasm32")]
fn contained<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    Ok(f())
}

/// Bracket nesting and prefix-operator runs, without recursion. Comments (line and nested
/// block comments) are skipped, so they cannot trip the bound.
fn scan_text(src: &str, policy: &ShaderPolicy) -> Result<(), ShaderError> {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut run = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut level = 1usize;
            i += 2;
            while i < bytes.len() && level > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    level += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    level -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                run = 0;
                if depth > policy.max_nesting {
                    return Err(ShaderError::new(
                        ShaderErrorKind::TooDeep,
                        format!("nested more than {} levels deep", policy.max_nesting),
                        Some(SourcePos::of(src, i)),
                    ));
                }
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                run = 0;
            }
            b'-' | b'!' | b'~' | b'*' | b'&' => {
                run += 1;
                if run > policy.max_operator_run {
                    return Err(ShaderError::new(
                        ShaderErrorKind::TooDeep,
                        format!("more than {} operators in a row", policy.max_operator_run),
                        Some(SourcePos::of(src, i)),
                    ));
                }
            }
            b' ' | b'\t' | b'\n' | b'\r' => {}
            _ => run = 0,
        }
        i += 1;
    }
    Ok(())
}

/// Where byte range `r` of the combined source (prelude + page) is in the page.
fn page_pos(page: &str, r: Range<usize>) -> Option<SourcePos> {
    let start = r.start.checked_sub(PRELUDE.len())?;
    Some(SourcePos::of(page, start))
}

fn span_pos(page: &str, span: Span) -> Option<SourcePos> {
    span.to_range().and_then(|r| page_pos(page, r))
}

fn parse_and_validate(page: &str) -> Result<(Module, ModuleInfo), ShaderError> {
    let mut combined = String::with_capacity(PRELUDE.len() + page.len());
    combined.push_str(PRELUDE);
    combined.push_str(page);
    let module = wgsl::parse_str(&combined).map_err(|e| {
        let at = e.labels().next().and_then(|(span, _)| span_pos(page, span));
        let mut message = e.message().to_owned();
        if let Some((_, label)) = e.labels().next()
            && !label.is_empty()
        {
            message.push_str(": ");
            message.push_str(label);
        }
        ShaderError::new(ShaderErrorKind::Syntax, message, at)
    })?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .map_err(|e| {
            let at = e.spans().find_map(|(span, _)| span_pos(page, *span));
            let mut message = e.as_inner().to_string();
            let mut source = std::error::Error::source(e.as_inner());
            while let Some(s) = source {
                message.push_str(": ");
                message.push_str(&s.to_string());
                source = s.source();
            }
            ShaderError::new(ShaderErrorKind::Invalid, message, at)
        })?;
    Ok((module, info))
}

/// An integer counter value of a recognized loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Int {
    I32(i32),
    U32(u32),
}

impl Int {
    fn same_type(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Int::I32(_), Int::I32(_)) | (Int::U32(_), Int::U32(_))
        )
    }

    fn cmp(self, op: BinaryOperator, other: Self) -> Option<bool> {
        let (a, b) = match (self, other) {
            (Int::I32(a), Int::I32(b)) => (i64::from(a), i64::from(b)),
            (Int::U32(a), Int::U32(b)) => (i64::from(a), i64::from(b)),
            _ => return None,
        };
        Some(match op {
            BinaryOperator::Less => a < b,
            BinaryOperator::LessEqual => a <= b,
            BinaryOperator::Greater => a > b,
            BinaryOperator::GreaterEqual => a >= b,
            _ => return None,
        })
    }

    fn step(self, op: BinaryOperator, by: Self) -> Option<Self> {
        match (self, by, op) {
            (Int::I32(a), Int::I32(b), BinaryOperator::Add) => Some(Int::I32(a.wrapping_add(b))),
            (Int::I32(a), Int::I32(b), BinaryOperator::Subtract) => {
                Some(Int::I32(a.wrapping_sub(b)))
            }
            (Int::U32(a), Int::U32(b), BinaryOperator::Add) => Some(Int::U32(a.wrapping_add(b))),
            (Int::U32(a), Int::U32(b), BinaryOperator::Subtract) => {
                Some(Int::U32(a.wrapping_sub(b)))
            }
            _ => None,
        }
    }
}

fn flip(op: BinaryOperator) -> BinaryOperator {
    match op {
        BinaryOperator::Less => BinaryOperator::Greater,
        BinaryOperator::LessEqual => BinaryOperator::GreaterEqual,
        BinaryOperator::Greater => BinaryOperator::Less,
        BinaryOperator::GreaterEqual => BinaryOperator::LessEqual,
        other => other,
    }
}

struct Checker<'a> {
    module: &'a Module,
    source: &'a str,
    policy: &'a ShaderPolicy,
}

/// The function a statement or expression is in, for loop recognition.
struct FnCtx<'a> {
    function: &'a Function,
}

impl Checker<'_> {
    fn err(&self, kind: ShaderErrorKind, msg: impl Into<String>, span: Span) -> ShaderError {
        ShaderError::new(kind, msg, span_pos(self.source, span))
    }

    fn policy_err(&self, msg: impl Into<String>, span: Span) -> ShaderError {
        self.err(ShaderErrorKind::Policy, msg, span)
    }

    /// Where `fn <name>` is in the page, for errors about a function as a whole.
    fn fn_pos(&self, name: &str) -> Option<SourcePos> {
        let needle = format!("fn {name}");
        self.source
            .find(&needle)
            .map(|i| SourcePos::of(self.source, i))
    }

    fn run(&self) -> Result<u64, ShaderError> {
        let m = self.module;
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(m.to_ctx()).map_err(|e| {
            ShaderError::new(
                ShaderErrorKind::Policy,
                format!("a type is too large: {e}"),
                None,
            )
        })?;

        if let Some((h, _)) = m.overrides.iter().next() {
            return Err(self.policy_err(
                "pipeline-overridable constants (`override`) are not allowed",
                m.overrides.get_span(h),
            ));
        }
        if m.constants.len() > self.policy.max_constants {
            return Err(ShaderError::new(
                ShaderErrorKind::Policy,
                format!("more than {} constants", self.policy.max_constants),
                None,
            ));
        }
        if m.functions.len() + m.entry_points.len() > self.policy.max_functions {
            return Err(ShaderError::new(
                ShaderErrorKind::Policy,
                format!("more than {} functions", self.policy.max_functions),
                None,
            ));
        }

        // Types: array lengths and sizes.
        for (h, ty) in m.types.iter() {
            if let TypeInner::Array { size, .. } | TypeInner::BindingArray { size, .. } = ty.inner {
                match size {
                    ArraySize::Constant(n) if n.get() <= self.policy.max_array_len => {}
                    ArraySize::Constant(n) => {
                        return Err(self.policy_err(
                            format!(
                                "an array of {n} elements; at most {} are allowed",
                                self.policy.max_array_len
                            ),
                            m.types.get_span(h),
                        ));
                    }
                    _ => {
                        return Err(self
                            .policy_err("arrays must have a constant size", m.types.get_span(h)));
                    }
                }
            }
            if layouter[h].size > self.policy.max_type_bytes {
                return Err(self.policy_err(
                    format!(
                        "a type of {} bytes; at most {} are allowed",
                        layouter[h].size, self.policy.max_type_bytes
                    ),
                    m.types.get_span(h),
                ));
            }
        }

        // Globals: the prelude's `rweb`, and private variables.
        let mut private = 0u32;
        for (h, g) in m.global_variables.iter() {
            let span = m.global_variables.get_span(h);
            let ours = h.index() == 0
                && g.space == AddressSpace::Uniform
                && span.to_range().is_some_and(|r| r.end <= PRELUDE.len());
            if ours {
                continue;
            }
            match g.space {
                AddressSpace::Private => {
                    private = private.saturating_add(layouter[g.ty].size);
                    if private > self.policy.max_private_bytes {
                        return Err(self.policy_err(
                            format!(
                                "more than {} bytes of `var<private>` globals",
                                self.policy.max_private_bytes
                            ),
                            span,
                        ));
                    }
                }
                _ => {
                    return Err(self.err(
                        ShaderErrorKind::Interface,
                        "a shader canvas gets one binding, `rweb`; other resources (textures, \
                         samplers, buffers, workgroup memory) are not available",
                        span,
                    ));
                }
            }
        }

        // The entry point.
        let [ep] = m.entry_points.as_slice() else {
            return Err(ShaderError::new(
                ShaderErrorKind::Interface,
                format!(
                    "a shader canvas has exactly one entry point, a `@fragment` function; this \
                     source has {}",
                    m.entry_points.len()
                ),
                None,
            ));
        };
        let at = self.fn_pos(&ep.name);
        let iface = |msg: &str| ShaderError::new(ShaderErrorKind::Interface, msg, at);
        if ep.stage != naga::ShaderStage::Fragment {
            return Err(iface("the entry point must be a `@fragment` function"));
        }
        for arg in &ep.function.arguments {
            let ty = &m.types[arg.ty].inner;
            let ok = match arg.binding {
                Some(Binding::BuiltIn(BuiltIn::Position { .. })) => {
                    is_vec_f32(ty, VectorSize::Quad)
                }
                Some(Binding::Location { location: 0, .. }) => is_vec_f32(ty, VectorSize::Bi),
                _ => false,
            };
            if !ok {
                return Err(iface(
                    "the entry point may take `@builtin(position) vec4<f32>` and \
                     `@location(0) vec2<f32>` only",
                ));
            }
        }
        let output_ok = ep.function.result.as_ref().is_some_and(|r| {
            matches!(
                r.binding,
                Some(Binding::Location {
                    location: 0,
                    blend_src: None,
                    ..
                })
            ) && is_vec_f32(&m.types[r.ty].inner, VectorSize::Quad)
        });
        if !output_ok {
            return Err(iface(
                "the entry point must return `@location(0) vec4<f32>`",
            ));
        }

        // Functions, in arena order: a function only calls functions before it.
        let mut costs: Vec<u64> = Vec::with_capacity(m.functions.len());
        for (_, f) in m.functions.iter() {
            let c = self.function_cost(f, &costs, &layouter)?;
            costs.push(c);
        }
        let cost = self.function_cost(&ep.function, &costs, &layouter)?;
        if cost > self.policy.max_cost {
            return Err(ShaderError::new(
                ShaderErrorKind::Policy,
                format!(
                    "the shader may run up to {cost} operations per pixel; at most {} are allowed",
                    self.policy.max_cost
                ),
                at,
            ));
        }
        Ok(cost)
    }

    fn function_cost(
        &self,
        f: &Function,
        costs: &[u64],
        layouter: &naga::proc::Layouter,
    ) -> Result<u64, ShaderError> {
        let at = f.name.as_deref().and_then(|n| self.fn_pos(n));
        if f.expressions.len() > self.policy.max_expressions {
            return Err(ShaderError::new(
                ShaderErrorKind::Policy,
                format!(
                    "a function with more than {} expressions",
                    self.policy.max_expressions
                ),
                at,
            ));
        }
        if f.local_variables.len() > self.policy.max_locals {
            return Err(ShaderError::new(
                ShaderErrorKind::Policy,
                format!(
                    "a function with more than {} locals",
                    self.policy.max_locals
                ),
                at,
            ));
        }
        let local_bytes = f
            .local_variables
            .iter()
            .fold(0u32, |a, (_, v)| a.saturating_add(layouter[v.ty].size));
        if local_bytes > self.policy.max_private_bytes {
            return Err(ShaderError::new(
                ShaderErrorKind::Policy,
                format!(
                    "a function with more than {} bytes of locals",
                    self.policy.max_private_bytes
                ),
                at,
            ));
        }
        for (h, e) in f.expressions.iter() {
            if let Some(what) = forbidden_expression(e) {
                return Err(self.policy_err(
                    format!("{what} is not available to a shader canvas"),
                    f.expressions.get_span(h),
                ));
            }
        }
        let ctx = FnCtx { function: f };
        self.block_cost(&ctx, &f.body, costs)
    }

    fn block_cost(
        &self,
        ctx: &FnCtx<'_>,
        block: &Block,
        costs: &[u64],
    ) -> Result<u64, ShaderError> {
        let stmts: Vec<(&Statement, &Span)> = block.span_iter().collect();
        let mut total = 0u64;
        for (i, (stmt, span)) in stmts.iter().enumerate() {
            let c = match stmt {
                Statement::Emit(range) => range
                    .clone()
                    .map(|h| expression_weight(&ctx.function.expressions[h]))
                    .sum(),
                Statement::Block(b) => self.block_cost(ctx, b, costs)?,
                Statement::If { accept, reject, .. } => {
                    1 + self
                        .block_cost(ctx, accept, costs)?
                        .max(self.block_cost(ctx, reject, costs)?)
                }
                Statement::Switch { cases, .. } => {
                    let mut sum = 1u64;
                    for case in cases {
                        sum = sum.saturating_add(self.block_cost(ctx, &case.body, costs)?);
                    }
                    sum
                }
                Statement::Loop {
                    body,
                    continuing,
                    break_if,
                } => {
                    let before: Vec<&Statement> = stmts[..i].iter().map(|(s, _)| *s).collect();
                    let trips = self
                        .loop_trips(ctx, body, continuing, break_if.is_some(), &before)
                        .ok_or_else(|| {
                            self.policy_err(
                                format!(
                                    "loops must be `for` loops over an integer counter with a \
                                     constant start, a constant bound (`<`, `<=`, `>`, `>=`), \
                                     a constant step and at most {} iterations; nothing else \
                                     may assign the counter",
                                    self.policy.max_loop_trips
                                ),
                                **span,
                            )
                        })?;
                    let per = self
                        .block_cost(ctx, body, costs)?
                        .saturating_add(self.block_cost(ctx, continuing, costs)?);
                    u64::from(trips).saturating_add(1).saturating_mul(per)
                }
                Statement::Break
                | Statement::Continue
                | Statement::Return { .. }
                | Statement::Kill
                | Statement::Store { .. } => 1,
                Statement::Call { function, .. } => {
                    let callee = costs.get(function.index()).copied().ok_or_else(|| {
                        self.policy_err(
                            "a function may only call functions defined before it",
                            **span,
                        )
                    })?;
                    callee.saturating_add(1)
                }
                other => {
                    return Err(self.policy_err(
                        format!(
                            "{} is not available to a shader canvas",
                            statement_name(other)
                        ),
                        **span,
                    ));
                }
            };
            total = total.saturating_add(c);
            if total > self.policy.max_cost {
                return Err(self.policy_err(
                    format!(
                        "the shader may run more than {} operations per pixel",
                        self.policy.max_cost
                    ),
                    **span,
                ));
            }
        }
        Ok(total)
    }

    /// The exact trip count of a recognized `for` loop, if it is one and within bounds.
    fn loop_trips(
        &self,
        ctx: &FnCtx<'_>,
        body: &Block,
        continuing: &Block,
        has_break_if: bool,
        before: &[&Statement],
    ) -> Option<u32> {
        if has_break_if {
            return None;
        }
        let f = ctx.function;
        let exprs = &f.expressions;
        // The first statement after the condition's emits: `if cond {} else { break; }`.
        let Statement::If {
            condition,
            accept,
            reject,
        } = body.iter().find(|s| !matches!(s, Statement::Emit(_)))?
        else {
            return None;
        };
        if !accept.is_empty()
            || reject.len() != 1
            || !matches!(reject.iter().next(), Some(Statement::Break))
        {
            return None;
        }
        let condition = *condition;
        let Expression::Binary { op, left, right } = exprs[condition] else {
            return None;
        };
        let (var, bound, op) = match (self.counter_of(f, left), self.const_int(f, right)) {
            (Some(v), Some(b)) => (v, b, op),
            _ => match (self.const_int(f, left), self.counter_of(f, right)) {
                (Some(b), Some(v)) => (v, b, flip(op)),
                _ => return None,
            },
        };
        // The continuing block: emits, then `counter = counter ± step`.
        let mut stores = continuing
            .iter()
            .filter(|s| !matches!(s, Statement::Emit(_)));
        let update = stores.next()?;
        let Statement::Store { pointer, value } = update else {
            return None;
        };
        if stores.next().is_some() || self.local_of(f, *pointer) != Some(var) {
            return None;
        }
        let Expression::Binary {
            op: step_op,
            left: sl,
            right: sr,
        } = exprs[*value]
        else {
            return None;
        };
        if self.counter_of(f, sl) != Some(var) {
            return None;
        }
        let step = self.const_int(f, sr)?;
        // The start: a store right before the loop, or the variable's constant initializer,
        // or zero.
        let init_store = before
            .iter()
            .rev()
            .find(|s| !matches!(s, Statement::Emit(_)))
            .and_then(|s| match s {
                Statement::Store { pointer, value } if self.local_of(f, *pointer) == Some(var) => {
                    Some((*s, *value))
                }
                _ => None,
            });
        let start = match init_store {
            Some((_, v)) => self.const_int(f, v)?,
            None => match f.local_variables[var].init {
                Some(init) => self.const_int(f, init)?,
                None => match bound {
                    Int::I32(_) => Int::I32(0),
                    Int::U32(_) => Int::U32(0),
                },
            },
        };
        if !start.same_type(bound) || !start.same_type(step) {
            return None;
        }
        // Nothing else writes the counter or takes its address. (naga reuses one pointer
        // expression for every mention of a variable, so the stores are told apart by which
        // statement they are.)
        let mut allowed: Vec<&Statement> = vec![update];
        allowed.extend(init_store.map(|(s, _)| s));
        if !self.only_writes(f, var, &f.body, &allowed) {
            return None;
        }
        // Run the counter, with its type's wrapping, up to the bound.
        let mut v = start;
        let mut trips = 0u32;
        while v.cmp(op, bound)? {
            trips += 1;
            if trips > self.policy.max_loop_trips {
                return None;
            }
            v = v.step(step_op, step)?;
        }
        Some(trips)
    }

    /// Whether every store to `var` in `block` (recursively) goes through one of `allowed`,
    /// and no call takes its address.
    fn only_writes(
        &self,
        f: &Function,
        var: Handle<LocalVariable>,
        block: &Block,
        allowed: &[&Statement],
    ) -> bool {
        block.iter().all(|s| match s {
            Statement::Store { pointer, .. } => {
                self.local_of(f, *pointer) != Some(var)
                    || allowed.iter().any(|a| std::ptr::eq(*a, s))
            }
            Statement::Call { arguments, .. } => {
                arguments.iter().all(|a| self.local_of(f, *a) != Some(var))
            }
            Statement::Block(b) => self.only_writes(f, var, b, allowed),
            Statement::If { accept, reject, .. } => {
                self.only_writes(f, var, accept, allowed)
                    && self.only_writes(f, var, reject, allowed)
            }
            Statement::Switch { cases, .. } => cases
                .iter()
                .all(|c| self.only_writes(f, var, &c.body, allowed)),
            Statement::Loop {
                body, continuing, ..
            } => {
                self.only_writes(f, var, body, allowed)
                    && self.only_writes(f, var, continuing, allowed)
            }
            _ => true,
        })
    }

    /// The local variable `e` is a pointer to, if it is one directly.
    fn local_of(&self, f: &Function, e: Handle<Expression>) -> Option<Handle<LocalVariable>> {
        match f.expressions[e] {
            Expression::LocalVariable(v) => Some(v),
            _ => None,
        }
    }

    /// The counter variable `e` loads, if it is a load of an `i32`/`u32` local.
    fn counter_of(&self, f: &Function, e: Handle<Expression>) -> Option<Handle<LocalVariable>> {
        let Expression::Load { pointer } = f.expressions[e] else {
            return None;
        };
        let v = self.local_of(f, pointer)?;
        match self.module.types[f.local_variables[v].ty].inner {
            TypeInner::Scalar(s)
                if matches!(s.kind, ScalarKind::Sint | ScalarKind::Uint) && s.width == 4 =>
            {
                Some(v)
            }
            _ => None,
        }
    }

    /// `e` as an `i32` or `u32` constant, if it is one.
    fn const_int(&self, f: &Function, e: Handle<Expression>) -> Option<Int> {
        self.const_int_in(&f.expressions[e], 0)
    }

    fn const_int_in(&self, e: &Expression, depth: u32) -> Option<Int> {
        if depth > 4 {
            return None;
        }
        match *e {
            Expression::Literal(Literal::I32(v)) => Some(Int::I32(v)),
            Expression::Literal(Literal::U32(v)) => Some(Int::U32(v)),
            Expression::Constant(c) => {
                let init = self.module.constants[c].init;
                self.const_int_in(&self.module.global_expressions[init], depth + 1)
            }
            Expression::ZeroValue(ty) => match self.module.types[ty].inner {
                TypeInner::Scalar(s) if s.kind == ScalarKind::Sint && s.width == 4 => {
                    Some(Int::I32(0))
                }
                TypeInner::Scalar(s) if s.kind == ScalarKind::Uint && s.width == 4 => {
                    Some(Int::U32(0))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

fn is_vec_f32(ty: &TypeInner, size: VectorSize) -> bool {
    matches!(ty, TypeInner::Vector { size: s, scalar } if *s == size && scalar.kind == ScalarKind::Float && scalar.width == 4)
}

/// What a forbidden expression is, for the error.
fn forbidden_expression(e: &Expression) -> Option<&'static str> {
    Some(match e {
        Expression::ImageSample { .. }
        | Expression::ImageLoad { .. }
        | Expression::ImageQuery { .. } => "texture access",
        Expression::AtomicResult { .. } => "an atomic operation",
        Expression::WorkGroupUniformLoadResult { .. } => "`workgroupUniformLoad`",
        Expression::ArrayLength(_) => "`arrayLength`",
        Expression::RayQueryVertexPositions { .. }
        | Expression::RayQueryProceedResult
        | Expression::RayQueryGetIntersection { .. } => "ray queries",
        Expression::SubgroupBallotResult | Expression::SubgroupOperationResult { .. } => {
            "a subgroup operation"
        }
        Expression::CooperativeLoad { .. } | Expression::CooperativeMultiplyAdd { .. } => {
            "a cooperative matrix operation"
        }
        Expression::Override(_) => "an `override` constant",
        _ => return None,
    })
}

/// The cost of evaluating one expression: built-in functions count 4, derivatives 2, the
/// rest 1.
fn expression_weight(e: &Expression) -> u64 {
    match e {
        Expression::Math { .. } => 4,
        Expression::Derivative { .. } => 2,
        _ => 1,
    }
}

fn statement_name(s: &Statement) -> &'static str {
    match s {
        Statement::ControlBarrier(_) | Statement::MemoryBarrier(_) => "a barrier",
        Statement::ImageStore { .. } => "a texture store",
        Statement::Atomic { .. } | Statement::ImageAtomic { .. } => "an atomic operation",
        Statement::WorkGroupUniformLoad { .. } => "`workgroupUniformLoad`",
        Statement::RayQuery { .. } | Statement::RayPipelineFunction(_) => "ray tracing",
        Statement::SubgroupBallot { .. }
        | Statement::SubgroupGather { .. }
        | Statement::SubgroupCollectiveOperation { .. } => "a subgroup operation",
        _ => "this statement",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_one_based_and_count_characters() {
        let s = "ab\ncdé\nf";
        assert_eq!(SourcePos::of(s, 0), SourcePos { line: 1, column: 1 });
        assert_eq!(SourcePos::of(s, 3), SourcePos { line: 2, column: 1 });
        // `é` is two bytes; the `\n` after it is column 4.
        assert_eq!(SourcePos::of(s, 7), SourcePos { line: 2, column: 4 });
        // Inside a character: back to its start.
        assert_eq!(SourcePos::of(s, 6), SourcePos { line: 2, column: 3 });
        assert_eq!(SourcePos::of(s, 1000), SourcePos { line: 3, column: 2 });
    }

    #[test]
    fn uniforms_have_the_prelude_layout() {
        let u = ShaderUniforms {
            resolution: [640.0, 480.0],
            frame: 7,
            params: [[0.0; 4], [0.0, 0.0, 0.0, 2.5], [0.0; 4], [0.0; 4]],
            ..Default::default()
        };
        let b = u.to_bytes();
        assert_eq!(&b[0..4], &640f32.to_le_bytes());
        assert_eq!(&b[20..24], &7u32.to_le_bytes());
        assert_eq!(&b[60..64], &2.5f32.to_le_bytes());
        // The prelude's struct is exactly this size.
        let m = wgsl::parse_str(PRELUDE).unwrap();
        let mut l = naga::proc::Layouter::default();
        l.update(m.to_ctx()).unwrap();
        let (h, _) = m.global_variables.iter().next().unwrap();
        assert_eq!(
            l[m.global_variables[h].ty].size as usize,
            ShaderUniforms::BYTES
        );
    }
}
