# hydra-rust language specification

This document specifies the scripting language accepted by `hydra_rust::eval()` —
the dialect of [Rhai](https://rhai.rs/) that compiles to GLSL fragment shaders,
and the JS-compatibility layer that lets real [hydra-synth](https://hydra.ojack.xyz/)
sketches run largely unmodified. It describes the *current implementation*
(`src/eval.rs`, `src/library.glsl`, and the preprocessing passes in `src/*.rs`),
not an aspirational design — anything marked "stub" or "not implemented" is a
known gap, not an oversight.

## 1. Execution model

A patch is a single string of source code, evaluated by `eval(code: &str) ->
Result<EvalResult, String>`. Evaluation has three stages:

1. **JS-compatibility preprocessing** (§4) — a fixed pipeline of textual
   rewrites turns common real-hydra.js idioms into valid Rhai before the
   script is parsed at all.
2. **Rhai evaluation** — the rewritten source runs on a fresh `rhai::Engine`
   with hydra's functions and reactive globals registered (§2, §3, §5). This
   builds an in-memory `Node` tree (an AST of chained operations) per output
   buffer; it does **not** touch the GPU.
3. **GLSL codegen** — each buffer's `Node` tree is compiled to a
   `mainImage(out vec4 c, in vec2 st)` GLSL function (`compile_node` in
   `eval.rs`), wrapped in a fixed preamble/uniform block (`shader.rs`) and the
   GLSL function library (`library.glsl`, generated into `src/glsl.rs` from
   `build.rs`). The caller (`ShaderRenderer` / the `hydra` binary) compiles and
   runs this shader via OpenGL 3.3 core.

A fresh `Engine` and `Scope` are created on **every** call to `eval()` — there
is no persistent script state across evaluations. Anything a script needs
must be declared within that same string.

## 2. Program structure

A chain is one source function followed by zero or more geometry/color/blend/
modulate operations, terminated (implicitly or explicitly) by `.out(bufIdx)`:

```
osc(60.0, 0.1, time * 0.5)
  .kaleid(4.0)
  .color(1.0, 0.5, 0.3)
  .modulate(noise(3.0, 0.1), 0.02)
  .rotate(0.0, 0.1)
  .out()
```

- **Exactly one source** must start a chain (`chain must start with a source`
  if missing); a chain may not contain a second source (`chain must have
  exactly one source`).
- **`.out()`** writes to buffer `o0`; **`.out(o1)`** (or any of `o0`-`o3`)
  targets that buffer explicitly.
- If a script's final expression is a bare `Node` (no explicit `.out(...)`)
  *and* no buffer has been written yet, it's written to `o0` implicitly.
- **`render()`** displays all 4 buffers in a 2x2 grid; **`render(n)`**
  displays only buffer `n`. Default display mode is buffer `0`.
- **`hush()`** clears all four buffers and resets `o0` to solid black.
- Multiple statements are just Rhai statements, one per chain (see §4,
  step 20, `asi`, for how missing `;` between them is handled).
- **Nesting limit:** a chain passed as another chain's "other" operand
  (`.modulate(otherChain, ...)`) recurses through `compile_node`; total
  recursion depth is capped at 16 (`MAX_DEPTH`), erroring `nesting too deep
  (max 16)` beyond that.

## 3. Reactive values

These identifiers are pushed into every script's `Scope` before evaluation.
Referencing one splices the given GLSL expression directly into the compiled
shader — they are **not** callback functions like in JS; there's no need to
wrap them in `() => ...` (see §4, step 14, `arrow`, for what happens if a
script does anyway).

| Identifier | GLSL expression | Notes |
|---|---|---|
| `time` | `iTime` | **Reassignable** (`time = 0`), unlike the others below. Reassignment only rebinds the local script variable for the rest of *this* evaluation — the live `iTime` uniform keeps incrementing regardless. |
| `beat` | `iBeat` | Constant. Computed by the host as `time * (tempo / 60)`. |
| `tempo` | `iTempo` | Constant. Host-controlled (BPM), not settable from a script. |
| `phase` | `iPhase` | Constant. Host-controlled. |
| `mouseX`, `mouseY` | `iMouse.x`, `iMouse.y` | Constants, normalized `[0, 1]`. |
| `mouse.x`, `mouse.y` | `iMouse.x`, `iMouse.y` | Same values, object-property form matching real hydra.js. `mouse` itself is a marker value, not reassignable in any useful way. |
| `width`, `height` | `iResolution.x`, `iResolution.y` | Constants — canvas resolution in pixels. |
| `window.innerWidth`, `window.innerHeight` / bare `innerWidth`, `innerHeight` | `iResolution.x`, `iResolution.y` | Same values, DOM-style form some sketches use instead (bare, since in a real browser `window` is the global object). |
| `a.fft[i]` | `iFft[i]` | **`fft` feature** (included by `audio`). `i` may be an integer literal (clamped to `[0, NUM_FFT_BINS-1]`, currently 8 bins) or itself a reactive `GlslExpr`, in which case the index becomes `int(mod(expr, 8.0))` in GLSL. |
| `a.onset` | `iAudioRhythm.x` | **`fft` feature**. Transient envelope: jumps to 1 on a detected onset and decays exponentially with a 120 ms time constant. |
| `a.beat` | `iAudioRhythm.y` | **`fft` feature**. Estimated audio beat phase, `[0, 1)`, anchored to detected onsets; 0 while tempo is unknown. Independent of the host-controlled global `beat`. |
| `a.bpm` | `iAudioRhythm.z` | **`fft` feature**. Estimated audio tempo, 60-200 BPM; 0 while unknown. In the desktop app, using it enables audio-driven menu tempo and global beat timing. |

Arithmetic between these values and plain numbers works via operator
overloads registered on the underlying `GlslExpr` wrapper type (`+ - * / %`,
unary `-`), e.g. `time * 0.5 + 1` is valid and produces `(((iTime * 0.5)) +
1.0)`. `%` compiles to GLSL's `mod()` (GLSL's native `%` is integer-only;
everything here is float-typed).

### Math functions

`sin cos tan asin acos atan abs fract floor ceil sqrt sign exp log` are
registered as free functions. Each has two families of overloads:

- Taking a `GlslExpr` (or a plain number combined with one via the operators
  above) → returns a `GlslExpr` wrapping the equivalent GLSL call, e.g.
  `sin(time)` → GLSL `sin(iTime)`.
- Taking a plain `f64`/`i64` → evaluated immediately in Rust, returns a plain
  number (e.g. `sin(4)` → `-0.7568...`, a static value baked into the shader
  as a literal, not a live expression).

`pow`, `min`, `max` are two-argument versions of the same pattern; `atan`
additionally has a two-argument GLSL overload (`atan(y, x)`, matching JS's
`Math.atan2`).

## 4. The JS-compatibility layer

Real hydra.js sketches are JavaScript; hydra-rust's DSL is Rhai. Rather than
implementing a JS parser, `eval()` runs the source through a fixed pipeline
of small, targeted textual rewrites (`src/eval.rs::eval`, in this order) that
turn the common JS idioms found in real sketches into valid Rhai, before any
of it is parsed. Each pass is its own module with its own unit tests; all are
string/comment-aware (via the shared scanner in `src/srcscan.rs`, which masks
out `"..."`, `'...'`, `` `...` `` string bodies and `//`/`/* */` comments so
none of the passes below ever rewrite something inside a string or comment).

Pipeline order (each step's output feeds the next):

1. **`whitespace::normalize_whitespace`** — real sketches, often copy-pasted
   from a web page or word processor, sometimes contain non-ASCII Unicode
   whitespace (non-breaking spaces, en/em spaces, ideographic space, ...).
   Rust's `char::is_whitespace()` (used throughout the other passes here)
   already treats these as whitespace, but Rhai's lexer only recognizes
   ASCII space/tab/CR/LF — anything else in code position is a hard
   "Unexpected '<char>'" lex error, even though the character is visually
   indistinguishable from a normal space. Maps every such character to a
   plain ASCII space. Runs first, unconditionally (no string/comment
   masking needed): even inside a string, one of these renders identically
   to a regular space, so there's no reason to preserve the distinction.
2. **`quotes::rewrite_single_quoted_strings`** — JS treats `'...'` and
   `"..."` identically as general strings. Rhai's `'x'` syntax is a
   *character* literal (exactly one character); any real multi-character
   JS string written with single quotes (`.ease('sin')`) would otherwise fail
   to lex at all. Rewrites `'...'` → `"..."` (unescaping `\'`, escaping
   embedded `"`). Runs early because every later pass's string/comment
   masking depends on a consistent double-quoted view of the source.
3. **`numlit::insert_leading_zero`** — JS allows a decimal point with no
   leading digit (`.1`); Rhai's number grammar requires `0.1`. Inserts a `0`
   before any `.` immediately followed by a digit, unless the character
   immediately before it is itself a digit (so `1.5` is untouched).
4. **`jskeywords::rewrite_keywords`** — `var`/`null`/`new`/`await`/`async`/
   `import` are all Rhai-*reserved* keywords with no meaning registered to
   them; any bare appearance is already an unconditional hard syntax error,
   so substituting them can only help or be neutral. `var` → `let` (same
   declaration semantics here); `null` → `()` (Rhai's unit value); `new`,
   `await`, `async`, `import` are dropped entirely (`new Foo()` becomes a
   plain `Foo()` call — still fails gracefully with "Function not found" if
   `Foo` isn't registered, rather than a hard parse stop). Also rewrites JS
   strict (in)equality `===`/`!==` ("not a valid operator... Should it be
   '=='?") to `==`/`!=` — Rhai's equality already compares by value and
   type here.
5. **`kwargs::strip_named_args`** — real sketches commonly call hydra
   functions with each argument prefixed by its own (real) parameter name,
   e.g. `noise(scale=153.413, offset=0.165)` instead of the equivalent
   positional `noise(153.413, 0.165)`. This isn't a real JS named-argument
   feature — it's JS's ordinary assignment-expression-as-value trick
   (`foo(x = 5)` assigns global `x` *and* passes `5` as the argument),
   used purely as self-documenting call-site syntax (the "assigned" name
   always just repeats the real parameter name, and is never referenced
   again). Rhai has no assignment-as-expression at all, so this was a hard
   "Expecting ',' to separate the arguments" failure regardless of which
   function was being called. Strips the `name =` prefix from each such
   argument, keeping just its value. Deliberately leaves a parenthesized
   group untouched when it's actually a *parameter list* rather than a
   call's arguments — `function name(min=0, max=1) {...}` (step 6) or
   `(min=0, max=1) => ...` (step 22) have the exact same `name = value`
   shape, but there they're real default parameter values those later
   steps need to see intact; detected structurally (preceded by `function
   NAME`, or followed by `=>`) and copied verbatim instead of recursed
   into.
6. **`jsfunctions::rewrite_function_decls`** — rewrites JS *named* function
   declarations (`function name(a, b=1) { ... }`) into Rhai's own,
   similarly-shaped function syntax (`fn name(a, b) { ... }` — spelled
   `fn`; Rhai has no default parameter values of its own). Real sketches
   sometimes define small helpers this way (easing curves, custom math),
   and often call them relying on a default actually applying at a
   shorter arity (`r()` where `r` is declared `function r(min=0,max=1)`).
   Since Rhai resolves functions by arity, when every default is
   *trailing* (`a,b=1,c=2`, never `a=1,b`) each shorter arity is
   synthesized as its own `fn` forwarding to the next arity up with that
   default spliced in, cascading down to the full-arity original:
   `fn r(min,max) {BODY}`, `fn r(min) {r(min,1)}`, `fn r() {r(0)}`.
   Non-trailing defaults just get their header stripped, no shims (a
   shorter arity couldn't unambiguously fill the gap). Anonymous
   `function(...) { ... }` expressions are left alone, since they're often
   used as closures capturing outer-scope variables, which Rhai's
   `fn`-defined functions can't do. Runs `asi::insert_missing_semicolons`
   on the body's own inner content before copying it, even though this
   runs well before step 20's file-wide pass: that pass never inserts a
   `;` while bracket depth is above 0 anyway, true for everything inside
   this function's own `{`/`}` regardless of when it runs, so a
   multi-statement body with no explicit `;` between its own lines
   (ordinary real JS style) needs this handled locally, the same idea
   `forloop.rs` already uses for its own loop bodies.
7. **`iife::unwrap_iife`** — real sketches sometimes wrap their entire body
   in an immediately-invoked function expression to load an extension
   library first: `(() => { BODY })()` (`async`/`await` already stripped
   by step 4), or the `function` *expression* spelling of the exact same
   idiom (`(function() { BODY })()`, optionally named - an IIFE's own name
   is never referenced again either way), optionally followed by a
   promise `.then(...)`/`.catch(...)`/`.finally(...)` handler chain. Rhai
   has no `=>` closure syntax at all, so this was a hard parse failure.
   Matches only the *zero-parameter* form of either spelling (`(hydra) =>
   {...}` is left alone, since unwrapping would leave `hydra` unbound in
   the body) and reduces the whole construct — handler chain
   included — down to the bare `BODY` text, with **no** wrapping `{ }`:
   since this wrapper typically spans the sketch's entire top-level
   statement list, keeping a block around it would leave step 20's
   paren/bracket-depth tracking (which counts `{`/`}` the same as `(`/`[`)
   at depth 1 for the whole body, silently disabling semicolon insertion
   between the body's own top-level statements.
8. **`increment::rewrite_increment_decrement`** — Rhai has no `++`/`--`
   operator at all ("Unknown operator"). Rewrites a bare identifier's
   postfix/prefix `i++`/`i--`/`++i`/`--i` to `i += 1`/`i -= 1` — always the
   post/pre-neutral form, since the pre/post distinction only matters when
   the expression's own *value* is used, which doesn't happen in a hydra
   sketch (these appear almost exclusively in a `for`-loop's update clause
   or as a bare statement).
9. **`forloop::rewrite_for_loops`** — Rhai's own `for` loop is
   iterator-based only (`for x in expr { ... }`), with no three-clause
   C-style form at all. `for (let x of/in expr) { body }` maps almost
   directly onto it (`for x in expr { body }`); `for (init; cond; update)
   { body }` has no direct equivalent, so it's desugared into a `while`,
   wrapped in a block so the loop variable stays scoped to it the way
   JS's `let` in a for-header is: `{ init; while cond { body update; } }`
   (an empty `cond`, `for(;;)`, becomes `true`, matching JS's own "no
   condition" semantics). A brace-less single-statement body
   (`for (...) stmt;`, valid JS, seen in real sketches) is normalized to a
   block either way. Runs asi (step 20) directly on the loop body's own
   content before wrapping it (combined with the update clause, for the
   C-style form, so asi correctly sees "something follows" when deciding
   whether the body's last line needs a `;`) — otherwise the *global* asi
   pass, running much later, would hit the exact same "can't see inside
   this wrapper's own bracket depth" problem step 7 above describes for
   `iife`'s (removed) wrapping braces, except this pass's braces can't
   just be removed the way `iife`'s were, since a `while` genuinely needs
   a block body.
10. **`autolet::insert_missing_let`** — JS creates a variable implicitly on
   first assignment (`speed = 0.8`); Rhai requires `let`. Inserts `let `
   before the first bare assignment to any name not already known (built-in
   globals from §3, or a name this same pass already declared earlier in the
   script). Only fires at paren/bracket depth 0 — `let` is a statement, and
   isn't valid inside a function call's argument list or an array literal,
   where JS allows assignment-as-expression (`foo(x = 5)`).
11. **`mathjs::rewrite_math`** — rewrites `Math.<method>(...)` to the bare
   function name for every method with a registered equivalent (§3's math
   function list, plus `atan2`→`atan`), and `Math.PI`/`Math.E` to numeric
   literals. `Math.random()` → `random()`, a real Rhai function (registered
   in `eval.rs`, backed by a small dependency-free splitmix64-mixed PRNG)
   called once at script-eval time — same as everywhere else `Math.random()`
   appears in real sketches, since hydra-rust has no per-frame closures for
   a "reactive" random to mean anything else. Anything else under `Math.*`
   is left untouched.
12. **`argtrunc::truncate_extra_args`** — JS silently ignores extra arguments
   beyond a function's declared parameters; Rhai has no such leniency and
   errors "Function not found" if no overload matches the arity. Truncates
   each known hydra function's call-site argument list down to its real
   maximum (bracket/string-aware, and recursive so nested calls are
   truncated too). The per-function max-argument table lives in
   `argtrunc.rs::MAX_ARGS`; for blend/modulate-kind functions it counts the
   leading "other" operand as one of the arguments (e.g.
   `modulate(other, amount)` → max 2).
13. **`patcall::rewrite_pattern_calls`** — real sketches often store a reusable
   value as `pat = ()=>expr` and invoke it later as `pat()`, JS-callback
   style. Since step 14 reduces such definitions to a plain value (not a
   callable), a later zero-argument call to a name bound this way is
   rewritten to a bare reference (`pat()` → `pat`). Must run before arrow-
   stripping, since it needs to see the `()=>` marker to know which names
   qualify. Only the exact zero-arg-arrow-then-zero-arg-call shape is
   rewritten; a call with any arguments is left alone.
14. **`arrow::strip_zero_arg_arrows`** — strips the `()=>` wrapper JS uses to
   mark a value as per-frame-dynamic (`rotate(()=>time*0.1)` →
   `rotate(time*0.1)`). This is safe here because hydra-rust's reactive
   values (§3) are already "dynamic" without a wrapper — they compile
   straight into live GLSL uniform expressions. Also strips the
   destructured-parameter form real hydra.js per-frame callbacks use
   (`invert(({time})=>Math.sin(time)*3)` → `invert(Math.sin(time)*3)`,
   likewise for multiple properties, `({time,mouse})=>...`) — the
   destructured names are simply dropped, since they already resolve
   correctly in the body whenever they match one of hydra-rust's own
   globals. Deliberately **not** rewritten: multi-param or bare-identifier
   arrows (`(a,b)=>...`, `x=>...`, used for pattern/sequencer callbacks —
   unsupported), block-bodied arrows (`()=>{ ... }` — don't reduce to a
   single expression), and an arrow that's itself the right-hand side of a
   bare `TARGET =` assignment (`pat = ()=>solid()`) - step 22 (`arrowfn`)
   owns that position entirely instead, since it runs after `asi` has made
   every statement's own boundary unambiguous and needs to tell a genuine
   reactive-value body apart from an unsupported mutating-update idiom in
   disguise (`update = ()=>b+=1`).
15. **`closurefn::rewrite_argument_position_closures`** — rewrites an
   arrow function's parameter-list header into Rhai's own closure syntax
   (`|params|`) wherever it appears as anything *other* than the
   right-hand side of a bare assignment (step 14's and step 22's own
   cases, both excluded here the same way step 14 recognizes a preceding
   bare `=`). Real sketches commonly use JS's generic `Array` functional
   methods this way (`arr.reduce((a,b)=>a+b, 0)`, `[0,2,4].map((v,i)=>
   ...)`) — nothing to do with hydra's own chain API, typically one-time
   setup computation (palette generation, an audio-FFT sum) rather than
   per-frame reactive code. Rhai has no `=>` closure syntax at all, but
   *does* have its own (`|params| body`) that — unlike a plain `fn` — can
   capture outer-scope variables, and Rhai's own `Array::reduce`/`map`/
   `filter`/... already accept one directly, so this is a purely
   mechanical header swap: the body (expression or block, whatever
   ternaries/`Math.*`/etc. it contains) is left completely untouched,
   since Rhai's closure body grammar is otherwise identical to `fn`'s.
   Also picks up the zero-argument *block*-bodied case (`()=>{...}`) that
   step 14 deliberately leaves alone outside assignment position (its own
   stripping only ever applies to a value-producing expression body) —
   `||{...}` is exactly as valid a Rhai closure as any other arity.
   Deliberately left alone: a destructured-parameter arrow (`({time})=>
   ...`) — Rhai closures take a plain identifier list, not an object
   pattern; step 14 already handles the *expression*-bodied form of this
   shape, and the far rarer block-bodied form remains an unhandled gap.
16. **`objlit::rewrite_object_literals`** — rewrites JS object literals
   (`{key: value, ...}`) into Rhai's map literal syntax (`#{key: value,
   ...}`) wherever one appears in value position (a call argument,
   assignment RHS, array element, or nested property value) - Rhai's map
   literal grammar is otherwise identical, so only the leading `#` is
   missing. Real sketches pass these to calls hydra-rust doesn't implement
   (`s0.init({src: canvas})`, `P5({mode:"WEBGL"})`,
   `THREE.MeshBasicMaterial({color: 0x00ff00})`) — the call itself still
   won't do anything meaningful, but before this pass the object literal
   was an unconditional hard parse error that aborted the *entire* script;
   parsing it as an (unused) map lets whatever real hydra content follows
   it in the same script still run. A bare-identifier key that happens to
   be one of Rhai's own reserved words (currently just `default`) is
   additionally quoted (`"default": ...`), since Rhai doesn't allow it
   unquoted there even though real JS has no such restriction. Telling a
   value-position `{` apart from a *block* uses the same default JS itself
   does ("prefer block unless there's affirmative evidence otherwise"):
   only a `{` immediately preceded by `(`, `,`, `[`, `:`, a bare (non-
   comparison, non-arrow) `=`, or the `return` keyword counts as a value;
   anything else (including "nothing", i.e. start of input) is left alone.
   Runs after step 14, not before (step 15 sits between them but doesn't
   touch this shape - see its own module doc comment): a
   destructured-parameter reactive arrow (`({time})=>expr`) has a `{`
   preceded by `(`, exactly like a
   call-argument object literal - indistinguishable from this pass's
   purely local check alone, but step 14's own check is stronger and more
   specific (a destructure pattern is bare identifiers only, no `:`), so by
   running after it, any `{` this pass still sees immediately after `(` is
   guaranteed not to be a destructure pattern.
17. **`ternary::rewrite_ternaries`** — rewrites JS ternaries (`cond ? a : b`)
   into Rhai's `if`/`else` expression form (`if cond { a } else { b }`,
   valid since Rhai's `if`/`else` blocks evaluate to their last statement's
   value). Rhai has no `?:` operator at all ("Unknown operator: '?'").
   Boundaries are found structurally — a top-level `,`/`;`/bare `=` marks
   where a branch starts or ends, and brackets are recursed into — rather
   than via full expression-grammar parsing; nested/chained ternaries
   (`a?b:c?d:e`, right-associative) are handled via recursion on the
   extracted branches. Since this pass runs *before* `asi` (step 20), an
   else-branch with no `,`/`;`/bare `=` anywhere later in the file at all
   (a bare top-level assignment, e.g. `hh=height>width?width/height:1`
   with nothing after it but a newline) has no other terminator to stop
   at, and would otherwise swallow the *entire rest of the file* into its
   own branch text. The else-branch scan also stops at a bare newline that
   looks like a genuine statement boundary - mirroring `asi`'s own "does
   this line end here" heuristic (same two character sets, checked on both
   sides of the break) since this pass can't yet rely on a `;` already
   being there. A Rhai closure header (`|a,b,c|`, the form step 15
   produces for an argument-position arrow, which runs before this pass)
   is treated as one atomic unit to skip over, the same way a real bracket
   is - otherwise its own internal commas aren't real boundaries either,
   and the closure's *last* parameter name would leak into a ternary
   condition just because nothing else separates them (`arr.reduce(|acc,
   layer,idx| idx==0 ? layer : acc.add(layer))` needs `idx` to stay part
   of the closure header, not become part of the condition text) - and a
   leading closure header at the very start of an extracted condition is
   moved back outside the resulting `if`/`else`, the same way an arrow
   header already is.
18. **`commastmt::rewrite_top_level_comma_statements`** — rewrites a bare
   (non-parenthesized) top-level sequence of comma-joined statements
   (`loadScript(a), loadScript(b), setResolution(w,h)`) into
   semicolon-separated Rhai statements. Real sketches commonly load a
   community extension this way — `await loadScript(url1), await
   loadScript(url2), setResolution(w, h), canvas.setRelativeSize(1), ...` is
   a specific, widely-copy-pasted boilerplate line (the `hyper-hydra`/
   `geikha` canvas extension's setup snippet). JS allows a comma-expression
   as a standalone statement (each operand runs in order for side effects
   only), but Rhai has no comma operator at all. This is a different
   grammatical position from step 23 (`commaexpr`)'s own comma handling:
   that pass collapses a comma-tuple used *as a value* down to its last
   term; this one splits a comma chain used *as a sequence of statements*
   into separate ones. Scoped narrowly: only a comma at true top-level
   bracket depth (outside every `(`/`[`/`{` in the script) is touched,
   since any call's own argument-list commas or any array/object literal's
   commas are inherently nested one level inside their own brackets. One
   exception is excluded on purpose: a genuine `let`/`const` multi-variable
   declarator list (`let a=1, b=2`) is also a bare depth-0 comma chain, but
   needs each declarator to repeat the keyword (`let a=1; let b=2;`), a
   different, not-yet-handled transform — so a comma between `let`/`const`
   and its next terminating `;` is left alone, *unless* the very next token
   after that comma (skipping whitespace) is itself a fresh `let`/`const`.
   That lookahead matters because `autolet` (step 10) runs first and is
   itself comma-agnostic — it inserts `let` before every bare assignment it
   finds regardless of what separates it from the previous one, so a
   chain like `rn=1,a=2,dx=rn()` becomes `let rn=1,let a=2,let dx=rn()` by
   the time this pass sees it. Without the lookahead, the first `let` would
   look like the start of one legitimate multi-declarator list and suppress
   splitting for the entire rest of the chain; the repeated keyword is the
   signal that these are actually independent statements, not continuation
   commas of a single declaration. The lookahead also exits the declarator
   list (splits regardless) if what follows the comma isn't even a
   plausible declarator name at all — not a bare identifier, or an
   identifier immediately followed by `(`/`.` (a call or property-path
   access, e.g. `let S=0.5,0.1` or `let a=1,foo()`) — since `autolet` only
   ever prefixes bare *assignments*, so a literal, call, or member access
   right after the comma was never turned into (or was ever part of) a
   real declarator to begin with. Runs before `asi`: by the time `asi` sees
   this, each comma-joined call is already its own semicolon-terminated
   statement.
19. **`ifstmt::brace_bare_if_bodies`** — wraps a JS brace-less
   single-statement `if (cond) stmt;` / `if (cond) stmt1; else stmt2;`
   body in `{ }`. Real sketches very commonly write this (valid JS, and
   idiomatic for a short guard clause like `if (t < 1) return [1, 0,
   0];`) - Rhai's own `if` requires a brace-delimited block on every
   branch, no bare-statement form at all ("Expecting '{' to start a
   statement block"). Runs *before* `asi`, not after - critically so:
   `asi` has no idea what an `if` header even is, just bracket depth and
   line endings, so a brace-less `if (cond)\nBODY` (real, common
   multi-line style) leaves the condition's own line ending in `)` - not
   one of `asi`'s "continues" characters - so `asi`, seeing a complete-
   looking line followed by a fresh-looking statement, would insert a `;`
   **right after the condition** if this pass ran after it, turning it
   into `if (cond);` before ever reaching this pass - a *valid-looking but
   silently wrong* transformation once wrapped in `{ }` (an empty branch,
   with `BODY` now unconditional right after it) - worse than the loud
   parse error it replaces, since it would evaluate successfully with the
   wrong behavior instead of failing. Running before `asi` avoids the
   interaction entirely: once a brace-less body is wrapped in `{ }`,
   `asi`'s own bracket-depth tracking correctly sees the whole
   `if`/`else` construct as one balanced unit. Without `asi` having
   already run, a body with no explicit `;` of its own needs the same
   "does this line genuinely end here" newline heuristic step 17
   (`ternary`) uses for exactly the same reason (same pass-ordering
   constraint, same fix). `else if` chains are handled without double-
   wrapping (`else if cond { .. } else { .. }`, not an extra `else { if
   .. }` nesting level), and an already-braced body is still recursively
   reprocessed, since a matched `if` construct is otherwise replaced as
   one atomic span, and a nested un-braced `if` inside it would never be
   found.
20. **`asi::insert_missing_semicolons`** — JS has automatic semicolon
   insertion; Rhai doesn't. Real multi-buffer sketches routinely put each
   statement on its own line with no `;` (`osc(10).out(o0)\nosc(20).out(o1)`).
   Inserts `;` at line breaks that are genuine statement boundaries (bracket
   depth 0, and neither the end of the current line nor the start of the
   next one looks like a continuation — an operator, a trailing comma/open
   bracket, or a leading `.`/closing bracket/operator on the next line).
21. **`destructure::rewrite_destructuring_declarations`** — rewrites a JS
   destructuring declaration (`const { a, b } = EXPR;` / `let [x, y] =
   EXPR;`) into a plain `let NAME = ();` per bound name, discarding `EXPR`
   entirely. Rhai's own `let`/`const` bind exactly one plain identifier -
   no destructuring-pattern target at all ("Expecting name of a
   variable"). By far the most common real shape is extracting named
   exports from a dynamically-imported module (`const {
   sculptToHydraRenderer } = await import("https://...")`) - `import`/
   `await` are already stripped as bare keywords elsewhere in the
   pipeline, so `EXPR` here is never anything meaningful regardless of how
   the destructuring target itself is handled: hydra-rust has no dynamic
   module loading (see `loadScript`'s own no-op treatment), so whatever
   names would have been extracted were always going to be undefined.
   Binding each one to `()` means a later real reference to it fails as an
   ordinary runtime error instead of a hard parse error that stops the
   whole script. `EXPR` is discarded unevaluated rather than genuinely
   indexed/property-accessed to extract real values - safer for the
   dominant import case above, at the cost of not correctly supporting the
   rarer case where `EXPR` is a real, meaningful call (`const [x, y] =
   orbitWithNoise(...)`) - a deliberately accepted small loss of fidelity
   rather than a crash. Deliberately narrow: only a flat pattern of plain
   identifiers is recognized - shorthand (`{ a }`), renamed (`{ a: b }`,
   binds `b`), rest (`{ ...rest }` / `[...rest]`, binds `rest`), or an
   array element (`[a, b]`, empty holes skipped); a default value (`{ a =
   1 }`) or a nested pattern (`{ a: { b } }`) bails out entirely rather
   than guessing. Runs after `asi`: the pattern's own `{`/`[` keeps `asi`'s
   bracket-depth tracking above zero while scanning across it (no
   ambiguity like step 19's own `if`-header problem), so the whole
   declaration is already properly `;`-terminated by this point, making
   "scan to the next top-level `;`" a reliable way to find where the
   value expression (about to be discarded) ends.
22. **`arrowfn::rewrite_named_arrows`** — real sketches commonly define
   small helpers as a *named* function-*value* assignment rather than
   `function name(...) {...}` (step 6) - either arrow-function spelling
   (`let el = (s,b,l) => shape(99,s,b)`, block-bodied `let f = (a,b) => {
   ... }`) or, just as commonly, the `function` *expression* spelling of
   the exact same idiom (`let f = function(a,b) { ... }`,
   `shapefm = function(r=.2,sm=.01){ ... }`). Rhai has no `=>` closure
   syntax and no function-as-expression at all (`fn` must be a top-level
   item), and unlike the zero-parameter reactive-value idiom (step 14),
   these are called elsewhere with real arguments — so they need to become
   genuine callable `fn` declarations, not a value substitution. Rewrites
   either spelling to `fn IDENT(params) { BODY }`, stripping any leading
   `let`/`const` and any default parameter values (not cascaded into
   arity-shim overloads the way step 6's does — no corpus evidence yet that
   this form commonly needs it). Arrow `params` may be parenthesized
   (`(a,b)`, possibly empty) or, for one parameter, bare (`v => ...`). An
   empty parameter list paired with a *block* body is unconditionally a
   real named helper; paired with an *expression* body (only possible for
   the arrow spelling - `function` has no expression-body form at all),
   it's almost always the reactive-value idiom instead (`pat = ()=>
   solid()`) assigned to a variable rather than used directly in argument
   position - `arrow.rs` (step 14) only strips this shape in *argument*
   position now, deferring the assignment-target position entirely to
   this pass. This pass does the equivalent substitution itself (`IDENT =
   BODY;`, preserving any `let`/`const` prefix) - *unless* the body is
   itself an assignment (`update = ()=>b+=0.01`) rather than a
   value-producing expression: that's not a value at all, it's an attempt
   at a per-frame *mutating* callback, an idiom with no possible
   equivalent here (nothing ever re-invokes a stored Rhai value per frame
   the way a real JS callback would) - dropped the same way a
   property-path target is (see below), rather than leave "assign the
   result of an assignment" for Rhai's parser to trip over. A
   `function`-expression may repeat a name after the keyword
   (`x = function x() {...}`, only for its own stack traces/self-reference)
   — accepted and discarded, since `IDENT` (the assignment target) is what
   actually becomes the callable name either way. If `IDENT` is a property
   path (`obj.prop = ...`, however deeply dotted) rather than a bare
   identifier, the whole statement is dropped instead, regardless of which
   spelling: Rhai has no way to declare a function "on" a property path,
   and every real instance of this shape in the corpus is JS/p5.js/DOM
   event-handler wiring (`p.setup = () => {...}`, `img.onload = function()
   {...}`) that nothing here would ever invoke anyway — dropping it is
   strictly no worse than the hard parse error it replaces. Runs right
   after `asi` (one more step still follows, see step 23): every other pass
   has already rewritten the body's own content, and an arrow's expression
   body (no `{ }`) needs an unambiguous end, which becomes just "the next
   top-level `;`" once `asi` has guaranteed one is there. A *block* body,
   though, still needs its own local `asi::insert_missing_semicolons` pass
   on just its inner content before being wrapped in `fn IDENT(...) {
   ... }`: the file-wide pass at step 20 never inserts a `;` while bracket
   depth is above 0, true for everything inside this block's own `{`/`}`
   - so a multi-statement body with no explicit `;` between its own lines
   (`update = () => {\n  b1 = a.fft[0]\n  b2 = a.fft[1]\n}`, common once
   `autolet` has already let-prefixed each line) would otherwise reach
   Rhai's parser exactly as broken as if `asi` had never run at all - the
   same idea `forloop.rs` uses for its own loop bodies, and step 6 for its
   function-*declaration* equivalent of this same idiom.
23. **`commaexpr::rewrite_comma_expressions`** — rewrites a parenthesized,
   non-call, comma-containing group (`(a, b, c)`) down to just its last
   term, `(c)` — JS's own comma-operator semantics (every sub-expression is
   evaluated in order, but only the last one's value survives). Rhai has no
   comma operator at all; a grouping paren containing a bare top-level
   comma is a hard parse error. Real sketches very commonly write this
   (`shape(4, (0.01, 0.2 + a.fft[2]), 1)`) where they plausibly *meant* an
   array `[a, b]` (hydra-rust's own pattern arrays elsewhere suggest
   exactly that intent) — but real hydra.js/JS would actually run this
   exact code via the comma operator, discarding the first value, so this
   matches that real, faithful behavior rather than guessing at author
   intent. A function call's own argument-list parens (`foo(a, b)`) and an
   arrow function's own parameter list (`(a, b) => ...`, including
   argument-position ones like `.fast((val,i)=>val*2)` that nothing earlier
   in the pipeline touches) are correctly left alone — distinguished the
   same way `objlit` (step 16) tells a block from a value: a `(` preceded
   by an identifier character or `)`/`]` is a call, and a `)` followed by
   `=>` is a parameter list. Runs last, on the fully-settled final shape of
   the code, so it isn't fighting any other pass still rewriting arrow
   functions or calls around it.

None of these passes attempt full JS parsing; each targets one specific,
empirically-observed idiom (found by running the pipeline against a corpus
of ~46,600 real, publicly-shared hydra sketches — see `examples/check_corpus.rs`)
and is scoped narrowly enough to avoid false positives on the surrounding
code. What's still unhandled — `await`/`async`/`new`/`var`/`null` (reserved
Rhai keywords colliding with real JS syntax, mostly from module-loading code
outside the scope of a visual patch DSL), `function(...) {...}` expression
syntax (same "block body doesn't reduce to an expression" limitation as
multi-statement arrows) — is left as syntax or semantic
errors from `eval()`, surfaced to the caller as `Err(String)`.

## 5. Buffers, sources, and text

- **`o0`-`o3`** (Rhai constants `0`-`3`): the four output buffers, each
  double-buffered (ping-pong) so a buffer can read its own previous frame.
- **`s0`-`s3`** (Rhai constants `100`-`103`): four external source slots,
  populated by camera capture (`initCam`, behind the `webcam` feature), a
  fetched image/animated GIF (`initImage`/`initGif`, behind the `image_url`
  feature), a decoded video file/URL (`initVideo`, behind the `video`
  feature), or a WebRTC video stream from another hydra-rust instance
  (`initStream`, behind the `stream` feature).
- **`src(idx)`**: reads a buffer or source as a chain-starting `Node`. `idx <
  100` reads buffer `idx`'s previous frame (`texture(iBufferN, st)`); `idx >=
  100` reads external source slot `idx - 100` (`texture(iSourceN, ...)`,
  vertically flipped and alpha forced to `1.0`, since camera frames are RGB).
  Any of `o0`-`o3`/`s0`-`s3` used **directly** as the second argument to a
  blend/modulate function (`.modulate(s0, 0.5)`) is implicitly converted the
  same way — real hydra.js treats these as first-class chainable objects;
  here it's a convenience conversion (`as_node` in `eval.rs`) rather than a
  real object model. A bare **`f64`** in that same position (`.mult(0.2)`,
  a common real-sketch idiom) is converted the same way `as_node` handles
  everything else there — into a flat color, `solid(v, v, v, 1)` —
  matching real hydra.js's own auto-promotion of a plain number into a
  texture. An `i64` there keeps its buffer/source-index meaning rather
  than also being colorized, since that's by far the dominant real usage.
- **`text("...")`**, **`strokeText("...")`**, **`fillStrokeText("...")`**,
  **`strokeFillText("...")`** (the `hydra-text.js` community extension):
  rasterizes a string (via the bundled Hack font) into a single shared
  text texture (`iText0`) and returns a chain reading it. Only one call's
  content is visible at a time (last one wins within an evaluation). All
  four accept an optional second `config` map. Its `fontSize` and `lineWidth`
  properties override the shared `hydraText` defaults without mutating them.
  `fontSize` accepts `"auto"` (default), percentages of the auto-fit size,
  or numeric pixel values/strings (optional `px`). `lineWidth` accepts
  pixels or percentages of the resolved font size (default `"2%"`).
  Fractional widths are supported, and zero disables stroking.
  These are static settings in the 512x512 texture's coordinate system;
  larger text clips rather than resizing the texture. Font sizes must
  resolve to `(0, 4096]` pixels. Invalid/non-static properties warn and use
  the built-in default for that property; an invalid config object warns
  and uses global settings. Defaults are local to an evaluation.
  `text` fills glyphs, `strokeText` draws hollow contours, and the other
  two combine fill and stroke. Strokes approximate centered outlines from
  an approximate distance field, including letter holes, with processing
  cost independent of stroke width. White fill/stroke means both combined
  drawing orders produce the same result; this is not browser-exact
  vector stroking. Font selection, colors, alignment, and other canvas
  styling remain accepted but ignored, including font-name string shorthand.
- **`initCam(slot)` / `initCam(slot, cameraIndex)`** (`webcam` feature only):
  requests slot `slot` (must be `s0`-`s3`, i.e. `>= 100`) be filled from
  camera `cameraIndex` (default `0`). This only queues a request in the
  returned `EvalResult`; actual capture happens on the host side
  (`SourceManager`), asynchronously, outside of `eval()`. Calling it on an
  output index (`o0`-`o3`, `< 100`, e.g. `o0.initCam()`) is rejected with
  an eval error - that used to silently resolve to `src(slot).out()`, a
  same-buffer read/write identity feedback loop that never starts a
  camera and leaves the display looking frozen on whatever was last
  rendered, with no error at all.
- **`initImage(slot, url)`**: without the `image_url` feature, a no-op
  (logged once) that still returns the slot's source `Node` for chaining.
  With it, this queues an `InitImage` request the same way `initCam` queues
  one; the host side (`ImageManager` in `imageload.rs`) fetches and decodes
  the URL on a background thread and uploads it to that slot once ready,
  through the same `upload_source` path camera frames use. Since a fetched
  image never changes, it's uploaded exactly once, not every frame.
- **`initGif(slot, url)`**: the animated counterpart to `initImage` -
  without `image_url`, the same no-op treatment. With it, `imageload.rs`'s
  `ImageManager` decodes every frame of the GIF up front (GIFs are small,
  short loops - no streaming decoder needed) and, on each subsequent
  `poll()`, works out which frame *should* currently be showing from
  elapsed real time against each frame's own delay (looping the whole
  sequence once its total duration has elapsed), re-uploading only when
  that frame actually changes.
- **`initVideo(slot, url)`**: without the `video` feature, the same no-op
  treatment. With it, `video.rs`'s `VideoManager` spawns a standalone
  `ffmpeg` binary as a subprocess (via the `ffmpeg-sidecar` crate - `ffmpeg`
  itself is never linked into this binary, only invoked at runtime, so it
  must be on `PATH`; missing it logs one warning and leaves the slot
  empty rather than erroring) with `-stream_loop -1 -re -i <url> ... -f
  rawvideo -pix_fmt rgb24`, decoding it as an unbounded stream rather than
  up front the way `initGif` does (a video's length isn't bounded the way
  a short GIF loop's is). A background thread per slot continuously reads
  decoded frames and keeps only the newest one; `poll()` drains it,
  uploading through the same path every other source uses. `-re` paces
  ffmpeg's own output to the video's real playback rate (so frames arrive
  roughly once per `poll()` rather than all at once), and `-stream_loop
  -1` loops the file indefinitely without any restart logic needed here.
  `url` may be a local file path or a remote URL - ffmpeg's own input
  handling covers both without any extra fetch code.
- **`initStream(slot, "host:port")`**: without the `stream` feature, the
  same no-op treatment (`url` accepted but ignored). With it, `stream.rs`'s
  `StreamManager` connects directly to another hydra-rust instance - either
  the companion `examples/webrtc_broadcast.rs` tool, or a script calling
  `broadcastStream(port)` (see §6) - over WebRTC. **Not** real hydra.js's
  own `initStream`/`pb.setName()`, which uses a bespoke, currently-broken
  browser signaling protocol with nothing to interoperate with (see
  `stream.rs`'s module doc comment for the full rationale). A single direct
  TCP connection to `addr` carries one SDP offer/answer exchange (no relay
  server, no STUN/TURN - host candidates only, since both instances are
  expected to be directly reachable, typically on the same LAN); once
  connected, incoming RTP is relayed to a standalone `ffmpeg` subprocess
  for VP8 decoding, the same "spawn `ffmpeg`, never link a codec library"
  treatment `initVideo` already gets.
- **`initScreen(slot[, screenIndex])`** requires a source slot and a nonnegative integer screen index.
  The `screen` feature queues native display capture for the standalone application.
  The default index is `0`.
  Wayland uses the desktop sharing dialog instead of selecting a display by index.
  Without `screen`, Rhai logs a warning and returns a chainable source.
  See [screen capture](DOCUMENTATION.md#feature-screen) for permissions, limits, and platform dependencies.

## 6. Function reference

Every entry below is a Rhai function taking a chain (or, for sources, no
chain) plus the listed parameters in order; trailing parameters may be
omitted and take their default. Parameter values may be plain numbers, a
reactive expression (§3), or a pattern (§7). GLSL semantics are in
`library.glsl`; only a short description is given here.

### Sources (start a chain)

| Function | Parameters (defaults) | Description |
|---|---|---|
| `osc(frequency=60, sync=0.1, offset=0)` | | RGB sine oscillator, offset per channel |
| `noise(scale=10, offset=0.1)` | | 3D simplex noise, animated via `offset * iTime` |
| `voronoi(scale=5, speed=0.3, blending=0.3)` | | Animated voronoi cell pattern |
| `shape(sides=3, radius=0.3, smoothing=0.01)` | | Regular polygon / circle |
| `gradient(speed=0)` | | Diagonal gradient, blue channel animated |
| `solid(r=0, g=0, b=0, a=1)` | | Flat color |
| `rings(freq=8, speed=0.1)` | | Concentric animated rings |
| `checker(cols=4, rows=4)` | | Checkerboard |
| `src(idx)` | | Read buffer/source `idx` (see §5) |
| `text("...")` / `strokeText(...)` / `fillStrokeText(...)` / `strokeFillText(...)` | | Filled, outlined, or filled-and-outlined rasterized text (see §5) |

The following are ported from popular community extensions real hydra.js
sketches load via `loadScript()` (a permanent no-op here, see the
[stub-function table](DOCUMENTATION.md#stub-functions-accepted-but-not-yet-implemented)) — `metagrowing/extra-shaders-for-hydra`,
AGPL-3.0, by Thomas Jourdan, unless noted otherwise:

| Function | Parameters (defaults) | Description |
|---|---|---|
| `spiral(a=1, b=5, thickness=0.1)` | | Archimedean-spiral band pattern |
| `turb(scale=10, offset=0.1, octaves=3)` | | Fractional Brownian motion (turbulence) |
| `uturb(scale=10, offset=0.1, octaves=3)` | | `turb`, normalized to `[0, 1]` |
| `unoise(scale=10, offset=0.1)` | | `noise`, normalized to `[0, 1]` |
| `whitenoise(size=10, dynamic=0)` | | Grayscale hash noise, blocky at `size` |
| `colornoise(size=10, dynamic=0)` | | `whitenoise`, independent per channel |
| `warp(scalei=10, offset=0.1, octaves=2, octavesinner=3, scale=1)` | | Domain-warped turbulence |
| `cwarp(scalei=10, offset=0.1, octaves=2, octavesinner=3, scale=1, focus=0.5)` | | `warp` with radial focus falloff |
| `ncontour(thresh=0.5, smooth=0.1, octaves=3, scale=5, speed=0.5, step=2)` | | Contour lines from layered noise |
| `pulse(edge=0.5, width=0.05, epsilon=0.001)` | | Single vertical pulse band |
| `pulsetrain(train=3, edge=0.5, width=0.05, epsilon=0.001)` | | Repeated pulse bands |
| `hextile(tiles=10)` | | Hexagonal tiling |
| `concentric(scale=100, centerX=0.5, centerY=0.5)` | | Concentric rings from a center point |
| `brick(width=0.25, height=0.08, gap=0.01)` | | Brick/masonry pattern |
| `wave(time=0, frequ=10, loops=3, thick=0.025)` | | Layered horizontal sine wave |
| `lissa(time=0, frequ=10, loops=3, thick=0.025)` | | Polar-coordinate Lissajous/harmonograph curve |

### Geometry (transform `st` before the source samples it)

| Function | Parameters (defaults) | Description |
|---|---|---|
| `rotate(angle=10, speed=0)` | | Rotate around center, optionally spinning over time |
| `scale(amount=1.5, xMult=1, yMult=1, offsetX=0.5, offsetY=0.5)` | | Scale around a pivot point |
| `scroll(scrollX=0.5, scrollY=0.5, speedX=0, speedY=0)` | | Offset + animated scroll, wraps |
| `scrollX(scroll=0.5, speed=0)` / `scrollY(...)` | | Single-axis scroll |
| `kaleid(sides=4)` | | Kaleidoscope mirror-fold |
| `pixelate(pixelX=20, pixelY=20)` | | Snap to a coarse pixel grid |
| `repeat(repeatX=3, repeatY=3, offsetX=0, offsetY=0)` | | Tile with per-row/column offset |
| `repeatX(reps=3, offset=0)` / `repeatY(...)` | | Single-axis tiling |
| `polar()` | | Cartesian → polar coordinates |
| `cart()` | | Polar → Cartesian coordinates |
| `fold(amount=1)` | | Mirror-fold coordinates |

The following are ported from popular community extensions.
`loadScript` itself remains a no-op; see the [stub-function table](DOCUMENTATION.md#stub-functions-accepted-but-not-yet-implemented).

| Function | Parameters (defaults) | Description |
|---|---|---|
| `inversion()` | | Circle inversion (`st /= dot(st, st)`) — `geikha/hyper-hydra`, MIT |
| `mirrorX(pos=0, coverage=1)` / `mirrorY(...)` | | Mirror-fold around `pos` — `geikha/hyper-hydra`, MIT |
| `mirrorX2(pos=0, coverage=1)` / `mirrorY2(...)` | | `mirrorX`/`mirrorY` variant, unflipped half — `geikha/hyper-hydra`, MIT |
| `mirrorWrap()` | | Fold coordinates into `[-1, 1]` then reflect — `geikha/hyper-hydra`, MIT |
| `mandeloffs(amt=0.05, offx=0, offy=0)` | | Offsets `st` by one step of a Mandelbrot iteration (`z -> z^2 + c`) — `geikha/hyper-hydra`, MIT |

### Color

| Function | Parameters (defaults) | Description |
|---|---|---|
| `color(r=1, g=1, b=1, a=1)` | | Multiply/recolor (sign-dependent blend with input) |
| `invert(amount=1)` | | Invert toward `1 - color` |
| `contrast(amount=1.6)` | | Push away from/toward mid-gray |
| `brightness(amount=0.4)` | | Additive brightness |
| `saturate(amount=2)` | | Scale distance from luminance |
| `hue(amount=0.4)` | | Rotate hue (via HSV round-trip) |
| `posterize(bins=3, gamma=0.6)` | | Quantize levels |
| `luma(threshold=0.5, tolerance=0.1)` | | Luminance-keyed alpha |
| `colorama(amount=0.005)` | | Cycle hue, wrap channels |
| `shift(r=0.5, g=0, b=0, a=0)` | | Per-channel fractional shift |
| `thresh(threshold=0.5, tolerance=0.04)` | | Hard luminance threshold |
| `r(scale=1, offset=0)` / `g(...)` / `b(...)` | | Isolate + scale one channel (broadcast to all 4 output channels) |
| `a(scale=1, offset=0)` | | Isolate + scale the alpha channel (broadcast) |
| `sum(scaleR=1, scaleG=1, scaleB=1, scaleA=1)` | | Weighted grayscale sum of channels, alpha preserved |

### Blend (combine with another chain)

| Function | Parameters (defaults) | Description |
|---|---|---|
| `add(other, amount=1)` | | Additive blend |
| `mult(other, amount=1)` | | Multiplicative blend |
| `blend(other, amount=0.5)` | | Linear cross-fade |
| `diff(other)` | | Absolute difference |
| `layer(other)` | | Alpha-composite `other` over the chain |
| `mask(other)` | | Use `other`'s luminance as an alpha mask |
| `sub(other, amount=1)` | | Subtractive blend |
| `colreflect(other, amount=1)` | | Cross product of the two chains' RGB (ported from a `loadScript` community extension) — `metagrowing/extra-shaders-for-hydra`, AGPL-3.0 |

### Modulate (use another chain's color to distort coordinates)

| Function | Parameters (defaults) | Description |
|---|---|---|
| `modulate(other, amount=0.1)` | | Offset `st` by `other`'s RG channels |
| `modulateScale(other, multiple=1, offset=1)` | | Scale by `other`'s RG channels |
| `modulateRotate(other, multiple=1, offset=0)` | | Rotate by `other`'s red channel |
| `modulateRepeat(other, repeatX=3, repeatY=3, offsetX=0.5, offsetY=0.5)` | | Tile with `other`-driven offset |
| `modulateRepeatX(other, reps=3, offset=0.5)` / `modulateRepeatY(...)` | | Single-axis version |
| `modulateKaleid(other, sides=4)` | | Kaleidoscope with `other`-driven radius |
| `modulateScrollX(other, scroll=0.5, speed=0)` / `modulateScrollY(...)` | | Scroll driven by `other`'s red channel |
| `modulatePixelate(other, multiple=10, offset=3)` | | Pixelation grid driven by `other` |
| `modulateHue(other, amount=1)` | | Hue-shift-like distortion from `other`'s G/B difference |

### Other

| Function | Description |
|---|---|
| `out()` / `out(bufIdx)` | Write chain to buffer `o0`, or `bufIdx` (see §2) |
| `render()` / `render(bufIdx)` | Display mode (see §2) |
| `hush()` | Clear all buffers (see §2) |
| `screencap()` | Requests one desktop PNG capture after the next rendered frame, without UI; repeated calls in one evaluation coalesce. Exposed as `EvalResult.screencap`; evaluation itself does no file I/O. Failed evaluation/shader compilation does not queue a desktop capture. Plugin logs an unsupported-operation warning |
| `random()` / `random(...)` | One-shot pseudo-random `f64` in `[0, 1)`, called once at script-eval time (target of `Math.random()`, see §4). Accepts and ignores 0-2 extra arguments, matching real JS's own excess-argument tolerance (real `Math.random()` takes none either) rather than implementing an actual ranged random some sketches seem to expect |
| `setResolution(w, h)` | Overrides the render buffers' own resolution, independent of the actual window size - the final display is still stretched to fill the window regardless (the classic hydra.js low-res/pixelation trick). Only applies when `w`/`h` are *statically* known numbers (clamped to `1..=4096`); reactive arguments (e.g. `setResolution(window.innerWidth, window.innerHeight)`) are treated as "no override" because render-target allocation is not a shader expression. Sticky: an evaluation that doesn't call `setResolution` at all leaves a previous override in place, rather than reverting to the window size |
| `o0-o3.setNearest()` / `.setLinear()` / `.setMode("nearest"\|"linear")` | Sets that buffer's texture sampling mode (both its ping-pong textures). Sticky like `setResolution`, unlike `render_mode` (§2) - matches real hydra.js, where the WebGL texture object isn't recreated on a re-eval either, so not calling these again on a later evaluation leaves whatever was last set alone. An unrecognized `setMode(...)` string is logged and ignored, not a hard error |
| `broadcastStream(port)` (`stream` feature) | Broadcasts this sketch's own rendered output - whatever `render()` (§2) currently displays - to any number of `initStream` (§5) connections on `port`, over WebRTC. Each viewer gets its own `RTCPeerConnection` (WebRTC has no multi-peer connection concept), but all share one `ffmpeg` encode - each encoded RTP packet is cloned and fanned out (`rtc::rtp::packet::Packet` derives `Clone`; `TrackLocalStaticRTP::write_rtp` takes `&self`, safe to call per-viewer without extra synchronization beyond the viewer-registry lock). A disconnected viewer's failed `write_rtp` prunes it from the registry; `ffmpeg` itself is only kept running while at least one viewer is connected. Captured off the GPU at the real window resolution, but a frame wider than 1280px (`broadcast.rs`'s `MAX_BROADCAST_WIDTH`) is downscaled by `ffmpeg` before the VP8 encode step, not sent at native resolution - found necessary via real testing, since realtime software encoding of a Retina display's actual (2x+) framebuffer resolution badly overwhelmed the CPU with no output ever reaching the peer. Not a real hydra.js function (unlike `initStream`, which mirrors one) - registered only behind `stream`, a plain "Function not found" without it, same as `note()`/`midi.*`. A second call while already broadcasting is a no-op (call `stopBroadcast()` first to change ports). See `broadcast.rs` |
| `stopBroadcast()` (`stream` feature) | Stops broadcasting |

### 6.1 MIDI (`midi` feature)

A native port of the real-world `hydra-midi` community extension
(github.com/arnoson/hydra-midi, `loadScript()`-loaded in real hydra.js -
there's no MIDI support in hydra-synth's own core at all), the same
treatment already given to several other `loadScript()`-loaded functions
(§6's "Ported community extension functions"). Behind the `midi` feature
(§8); without it, none of these are registered at all (plain "Function
not found").

| Function | Description |
|---|---|
| `note(nameOrNumber[, channel[, input]])` | A chainable gate: `1` while the note is held, `0` otherwise (not velocity). Channels use indices `0`–`15`; inputs accept a zero-based port index or exact name; `'*'` means any note/channel/input |
| `.velocity()` (on `note(...)`) | The note's last velocity, `0`-`1`, `0` once released |
| `.adsr(a, d, s, r)` (on `note(...)`) | An ADSR envelope (`a`/`d`/`r` in milliseconds, `s` a `0`-`1` sustain level) keyed to that note's on/off events, multiplied by the velocity captured when the note was triggered - ported from `hydra-midi`'s `lib/Envelope.ts`. A small fixed pool of 16 concurrent envelopes (`midi::NUM_MIDI_ENVELOPES`) is available per script |
| `cc(index[, channel[, input]])` | A chainable, raw CC value normalized to `0`-`1`, with the same selectors and wildcards as `note` |
| `.smooth(factor=0.01)` (on `cc(...)`) | Exponential slew (temporal smoothing) of the CC value |
| `aft()` | A chainable, channel-wide aftertouch value (MIDI status `0xD0`, channel pressure), normalized `0`-`1` |
| `aft(nameOrNumber[, channel])` | A chainable, per-note polyphonic aftertouch value (status `0xA0`, key pressure) for that note, normalized `0`-`1` - the *presence* of a note argument is what distinguishes this from channel-wide `aft()`, matching real hydra-midi exactly |
| `.range(lo, hi)` | Linearly remaps a `0`-`1` value (any of the above) into `[lo, hi]` |
| `.scale(factor)` | Multiplies a value (any of the above) |
| `.value(v => expression)` | Compiles a pure inline one-parameter numeric callback to live GLSL. Supports captured constants and shader math, including `time`; rejects blocks, assignments, arbitrary calls, and runtime-only branching |
| `_note(...)` / `_cc(...)` / `_noteVelocity(...)` / `_aft(...)` | The plain (non-chainable) equivalents of `note(...)`, `cc(...)`, `note(...).velocity()`, and `aft(...)`, for use inside a `()=>` wrapper (stripped by `arrow.rs`, see §4 step 14) |
| `midi.start()` / `.pause()` | Connects to (or disconnects from) every available MIDI input port - see below. `.start()` returns `midi` again, so `midi.start().show()` (the documented real hydra-midi idiom) still parses |
| `midi.show()` / `.hide()` | Shows/hides an egui overlay (`HydraApp::show_midi_overlay`) listing currently-held notes (with velocity) and non-zero CC values - a "current state" snapshot rather than real hydra-midi's own scrolling raw-message log (see below) |
| `midi.channel(n)` / `.input(n)` | Returns a reusable selector with local channel/input defaults, not a global mutation; chain `.input('Keys').channel(0).note(60)` or override with explicit call arguments |
| `midi.start({channel, input})` | Starts input and sets defaults for values created during this evaluation; other options are rejected |

Note names use standard scientific-pitch-notation/General-MIDI numbering
(`"C4"` -> 60, middle C), ported from `hydra-midi`'s own
`utils/getNoteNumber.ts` formula (`offset + (octave + 1) * 12`) - notably,
*not* what that file's own doc comment claims (`"C3"` as middle C); the
comment contradicts its own code, so this port follows the code.

Unfiltered fixed note/CC values retain their original uniform arrays.
Filtered or wildcard values use up to 64 scalar `iMidiValue` slots per
evaluation, with matching performed against per-input/per-channel event
history before upload. Wildcards read the latest matching event. Filters
also gate ADSR triggers and maintain independent filtered CC smoothing.
Slot IDs are local to an evaluation, as with envelopes; evaluate all
affected output buffers together to avoid reusing slots still referenced
by retained shaders from a previous evaluation.
The plugin preserves channels and exposes its one host-routed input as
index `0`, name `"host"`; it cannot identify devices hidden by DAW routing.

**Deliberate differences and limits:**
- **`midi.show()`'s overlay is a state snapshot, not a message log.** Real
  hydra-midi's monitor scrolls raw incoming MIDI messages as they arrive;
  this shows the currently-held notes and non-zero CC values instead
  (`MidiFrame`'s own per-frame snapshot, already computed for the GLSL
  uniforms), which is simpler to implement and just as useful for
  confirming a controller is connected and being read correctly.
- **`.value()` is symbolic, not a per-frame CPU callback.** Its pure inline
  expression is compiled once with a reactive argument, then evaluated by
  GLSL every frame. Unsupported callbacks fail explicitly. Use
  `cc(...).smooth(...).value(...)`; smoothing an arbitrary transformed
  expression is not supported.
- **`.adsr(...)`'s envelope is multiplied by the velocity captured at
  trigger time, held through the whole envelope (including release)** -
  real hydra-midi's own JS instead reads the note's *live* velocity every
  time, which (as best as this port's author could tell from its minified
  closure chain) actually drops to 0 the instant the note is released,
  silencing the release phase entirely. That's very likely an upstream
  quirk rather than intended behavior; this port implements the
  musically-obvious interpretation instead.

## 7. Patterns

An array literal (`[1, 2, 3]`) can be used almost anywhere a plain number
is expected. It compiles to an `iTime * speed * (iTempo / 60.0) + offset`
-indexed step function in GLSL that cycles through the values once per
beat (not once per raw second — ported from real hydra.js's
`array-utils.js`, whose index is scaled by `bpm/60`), one value per
`1.0`-wide step (see `Pattern::to_glsl` in `eval.rs`).

| Modifier | Effect |
|---|---|
| `.fast(speed)` | Multiplies the cycle rate (default `1`) |
| `.smooth()` / `.smooth(amount)` | Interpolates between the current and next value over an `amount`-beat-wide window (default `1`), using the selected easing curve or linear interpolation by default |
| `.offset(amount)` | Shifts the pattern's phase (default `0.5`, matching real hydra.js) |
| `.ease(name='linear')` | Selects `linear`, `sin`, or `easeIn`/`easeOut`/`easeInOut` with `Quad`, `Cubic`, `Quart`, or `Quint`; resets the smoothing window to `1`, matching upstream. Unknown names are logged and leave the pattern unchanged |
| `.fit(lo, hi)` | Remaps the array's own `[min, max]` into `[lo, hi]` (default `0, 1`), matching real hydra.js's `Array.prototype.fit`. Resets `.offset()` while preserving `.fast()`, `.smooth()`, and the easing curve |

`.reverse()` (Rhai's own array method, overridden here) returns the
reversed array for chaining (`[0,1].reverse().smooth()`), matching JS's
`Array.prototype.reverse()` rather than Rhai's built-in (which mutates in
place and returns nothing).

## 8. Feature flags

Optional Cargo features enable hardware, network, and dependency-heavy functionality.
These features remain off by default in source builds.

| Feature | Deps | Enables |
|---|---|---|
| `webcam` | `nokhwa` | `initCam(slot[, cameraIndex])`, populating `s0`-`s3` from a physical camera |
| `screen` | `xcap` on macOS/Windows; `ashpd`, `pipewire`, `x11rb` on Linux | `initScreen(slot[, screenIndex])`, populating `s0`-`s3` from native screen capture |
| `audio` | `cpal`, `rustfft` | `a.fft[i]`, `a.setBins(n)`, `a.setCutoff(c)`, `a.setScale(s)`, `a.setSmooth(s)`, `a.show()`/`a.hide()` (toggles an on-screen FFT-bins overlay) |
| `jack` | `audio`, CPAL's `jack` backend | Linux desktop `hydra --jack`: lazy JACK input instead of the default audio backend, also usable through PipeWire's JACK compatibility layer. The client is named `<NSM client ID>_in` when managed, otherwise `hydra_in`; inputs are not automatically connected |
| `image_url` | `image`, `ureq` | `initImage(slot, url)` / `initGif(slot, url)`, fetching and decoding the URL in the background (see `imageload.rs`) and populating `s0`-`s3` from it, the same way `initCam` populates them from a camera |
| `midi` | `midir` | `note(...)`, `cc(...)`, `_note`/`_cc`/`_noteVelocity`, `midi.*` - a native port of the real-world `hydra-midi` extension, see §6.1 |
| `video` | `ffmpeg-sidecar` | `initVideo(slot, url)`, streaming decoded frames from a local file or URL via a standalone `ffmpeg` subprocess (see `video.rs`) into `s0`-`s3`. Unlike the other deps here, `ffmpeg` itself isn't a Rust crate linked into the binary - it must be a separate executable on `PATH` at *runtime* |
| `stream` | `webrtc`, `rtc`, `tokio`, `bytes`, `async-trait` (+ `video`, for its `ffmpeg-sidecar`) | `initStream(slot, "host:port")`, receiving a WebRTC video stream from another hydra-rust instance (see `stream.rs`, §5) into `s0`-`s3`, and `broadcastStream(port)`/`stopBroadcast()`, sending this sketch's own rendered output the other way (see `broadcast.rs`, §6). Networking runs on background threads. |

Calling `initCam`/`a.fft[]`/`note()`/etc. in a build without `webcam`/
`audio`/`midi` produces a plain "Function not found" error from `eval()`
— there is no separate "feature not compiled in" error path. `initImage`/
`initGif`/`initVideo`/`initStream`/`initScreen` are the exceptions: they're *always*
registered (see §9), so they never hard-error either way; without
`image_url`/`video`/`stream`/`screen` they're just no-ops instead of real media sources.

The `fft` feature alone registers the audio scripting API for host-fed
audio without CPAL capture. `a.settings[i].cutoff`, `.scale`, and `.smooth`
are readable and writable static numeric settings for active bins;
`a.settings.length` is the bin count (maximum 8). Global setters update
every bin, and `setBins` resets settings to global defaults and clears
smoothing history. The existing magnitude/gain normalization is unchanged.
Hosts can pass `AudioAnalyzer::settings()` (or `AudioManager::settings()`)
to `eval_with_audio_settings()` to preserve reads across evaluations;
plain `eval()` starts with default settings.

Without `image_url`, `initImage`'s network fetch obviously can't happen at
all - but even *with* it enabled, note that `eval()` itself never touches
the network: it only records an `InitImage` request (see `SourceRequest`
in `eval.rs`) for the embedding app to act on later (`imageload.rs`'s
`ImageManager`, wired up in `src/bin/hydra/app.rs`). This means calling
`eval()` directly (as `examples/check_corpus.rs` does) is always
network-free, regardless of which features are compiled in.

### Audio onset and beat detection

```javascript
osc(10 + a.onset * 40)
  .rotate(() => a.beat * 6.28318)
  .brightness(a.onset * 0.3)
  .out()
```

The desktop app starts audio capture lazily for these properties, just as for
`a.fft[]`; the plugin uses its host's audio input. Onsets use positive spectral
flux from 1024-sample Hann-windowed FFTs, at a fixed 256-sample hop.
The threshold is the greater of recent mean flux times `threshold`, or `min_flux`.
Defaults are `threshold=2.5`, `min_flux=0.01`, and a minimum trigger interval of `0.2` seconds.
Detection is independent of FFT-bin cutoff, scale, and smoothing settings.

Scripts configure detection through `a.setOnsetThreshold(value)`, `a.setOnsetMinFlux(value)`, and `a.setOnsetMinInterval(seconds)`.
The threshold multiplier must be positive; the other values must be nonnegative.
All three accept finite static numbers only.
For example, `a.setOnsetThreshold(3.5); a.setOnsetMinFlux(0.02); a.setOnsetMinInterval(0.3)` rejects more transients.
Defaults preserve existing behavior, including the fixed `0.12` second onset-envelope decay.
Settings survive sample-rate changes, pending-audio overruns, and FFT-bin changes.
They also affect the onsets used for beat and tempo estimation.

Tempo is a basic inter-onset estimate, not a downbeat classifier or a full
music beat tracker. It needs at least four onsets (three intervals) within the
60-200 BPM range. Up to eight recent intervals must agree within 20% of their
median. Irregular rhythms can leave the tempo unknown, and subdivisions can
produce half/double-tempo estimates. Beat phase reanchors on detected onsets
and advances between them; tempo and phase return to 0 after two seconds
without an onset. A sustained tone or silence does not establish a tempo.

Analysis and envelope decay follow samples, not render calls or wall time.
Polling without new audio does not retrigger onsets or advance the beat clock.
Processing occurs off the audio callback, and onset latency includes the FFT
window and render polling. A bounded 65536-sample pending queue preserves
transients between frames; overruns log a warning and reset rhythm history.

Embedding hosts must call `AudioBuffer::set_sample_rate(rate_hz)` before
pushing samples (default 44100 Hz), then call `AudioAnalyzer::poll()` and pass
`AudioAnalyzer::features()` into `RenderUniforms::audio`, alongside the existing
FFT bins. Desktop capture and the plugin set the actual sample rate
automatically. Changing it resets rhythm history.

Embedding hosts apply `AudioRequest::SetOnset` with `AudioAnalyzer::set_onset(property, value)`.
For example, `analyzer.set_onset(OnsetProperty::MinFlux, 0.02)?` raises the minimum spectral change.
Import `OnsetProperty` from `hydra_rust::audio`.
`AudioAnalyzer::settings().onset_settings()` exposes the current detection settings.

## 9. Known gaps and stub functions

These functions are registered, but they do **not** do anything real.
See the [stub-function table](DOCUMENTATION.md#stub-functions-accepted-but-not-yet-implemented) for the current list.
That table remains the single reference for stub behavior.
`initScreen`, `initImage`, `initGif`, `initVideo`, and `initStream` have native implementations behind their matching features.
See §5 and §8 for source behavior.
`setResolution`, output sampling modes, and desktop `screencap()` also have native implementations.
See §6 for these functions and native alternatives to `loadScript`.

Not registered at all, and not silently tolerated: general JS callback
execution outside the supported shader-expression and setup-time closure
forms, and `var`/`new`/`async`/`await`/`null` as used in
JS module-loading or class-based code.

## 10. Standalone binary

`cargo run --bin hydra [-- <path-to-sketch.hydra>]` opens the editor with
that file loaded (falling back to the previous session's sketch, with a
logged warning, if the path can't be read). Both `eval()` errors ("patch
eval error: ...") and GLSL compile failures ("shader compile error: ...")
are shown as an in-app toast and logged via `log::error!`, so `RUST_LOG=error`
(or lower) surfaces either on the console for scripted workflows.
See [keyboard shortcuts](DOCUMENTATION.md#keyboard-shortcuts) for editor keybindings.
See [build instructions](DOCUMENTATION.md#build) for installation and compilation.

A sketch loaded via the CLI argument is **not** run automatically - it's
shown in the editor, with a persistent on-screen banner, until the user
explicitly evaluates it (Ctrl+Shift+Enter/Cmd+Shift+Enter to run the whole
file). This is deliberate: such a
file may not be one the user wrote themselves (e.g. shared online), and
could call `initCam()`/reference `a.fft[i]` to access the camera or
microphone (`webcam`/`audio` features), call `initImage(...)`/`initGif(...)`
to make an outbound network request to an arbitrary URL (`image_url`

feature), call `initVideo(...)` to spawn an `ffmpeg` subprocess against
an arbitrary local path or URL (`video` feature), call `initStream(...)`
to open a network connection to an arbitrary address, or call
`broadcastStream(...)` to open a network *listening* socket and stream
this app's own rendered output to whoever connects to it (`stream`
feature) - none of those should run just because the file was opened. The
restored previous session (the
user's own, already-run code) is exempt and still auto-evaluates as
before.

### 10.1 Scene banks

A native port of [HYDRACTRL](https://github.com/dxviie/HYDRACTRL)'s own
scene-bank system (`Bank`/`BankFile` in `src/bin/hydra/app.rs`): 4 banks
(`NUM_BANKS`) x 16 slots (`SLOTS_PER_BANK`), each slot holding a saved
sketch's source only (no thumbnail - no cheap equivalent in a native GL
app). `Alt+0-9/A-F` recalls a slot (loads + evaluates immediately, no
`pending_confirmation` gate - as explicit a user action as `Ctrl+O`'s
`load_file`, which behaves the same way); `Alt+Shift+0-9/A-F` saves the
editor's current code into a (possibly different) slot, also making it
the new `active_slot`. Independent of that shortcut, `update()` re-syncs
`banks[current_bank].slots[active_slot]` from `self.code` at the top of
*every* frame whenever `active_slot` is `Some(..)` (a cheap `Option<&str>`
comparison first, only actually cloning/writing on an real change) - so
the slot you're currently on is always current, and recalling a different
slot, cycling banks, `load_file`, or quitting never discards an
in-progress edit that was never explicitly saved. `Alt+Left/Right` cycles
between banks
(always - unlike HYDRACTRL, there's no MIDI program-change-driven bank
switch to defer to here); `Alt+X`/`Alt+I` export/import the *active*
bank's 16 slots as a `.bhr` (JSON) file, mirroring `save_file`/`load_file`
exactly. Banks are otherwise part of the regular session file
(`~/.hydra-rust.json`, `#[serde(default)]` on the new fields so an older
session file without them still loads). Five CLI flags parsed by
`main.rs`'s own small hand-rolled parser (no new dependency):
`-i/--input` (a named alternative to the historical bare positional
argument), `-bl/--bank-load <path>` (preloads a `.bhr` into the active
bank at startup), `-bs/--bank-save <path>` (pre-fills `Alt+X`'s export
target, skipping the save dialog), and `-sl/--slot-load <path>` /
`-ss/--slot-save <path>` - the single-sketch counterparts, reading/writing
a `.shr` ("slot hydra rust") file (`SlotFile { version, code }`, versus
`BankFile`'s `{ version, slots }`). `-sl` behaves like `-i` (sets the
starting editor code, going through the same `pending_confirmation` gate),
just JSON-wrapped; `-ss` has no keybinding to pre-fill a target for the
way `-bs` does, so it snapshots the starting code to that path immediately
at launch instead. `.shr` is mostly a convenience/consistency format - a
plain `.hydra` file already covers "one saved sketch" - but shares
`.bhr`'s versioned-JSON envelope.

While `Alt` is held, `update()` also strips every `egui::Event::Text` from
the frame's input before the editor's `TextEdit` gets a chance to read it
(`ctx.input_mut(|i| i.events.retain(...))`). Reading a key via
`ctx.input(|i| i.key_pressed(..))` (as the shortcuts above all do) doesn't
stop a focused `TextEdit` from *also* consuming the same keystroke; on
keyboard layouts where `Option`/`Alt` (+Shift) composes a symbol
(dead-key/accent composition, common on macOS), that composed character
would otherwise still get typed into the sketch alongside the shortcut
firing.

## 11. Adding a missing function

Most "missing function" corpus failures (§4's methodology) turn out to be
a real hydra.js function hydra-rust just hasn't implemented yet, rather
than a syntax issue. Adding one is almost always a two-part, mechanical
change - no new Rhai plumbing required, since `register_functions` in
`eval.rs` drives everything generically off one table.

1. **Write the GLSL body in `src/library.glsl`.** Signature shape depends
   on where the function sits in a chain (matching hydra.js's own `type`
   if you're porting a `setFunction({...})`-based community extension -
   see the ported functions at the end of `library.glsl` for real
   examples of each shape):

   | Chain position | Signature |
   |---|---|
   | Source (starts a chain) | `vec4 name(vec2 _st, float p1, ...)` |
   | Geometry / coord (transforms `st`) | `vec2 name(vec2 _st, float p1, ...)` |
   | Color (recolors the current value) | `vec4 name(vec4 _c0, float p1, ...)` |
   | Blend / combine (takes another chain) | `vec4 name(vec4 _c0, vec4 _c1, float p1, ...)` |
   | Modulate (another chain distorts `st`) | `vec2 name(vec2 _st, vec4 _c0, float p1, ...)` |

   All parameters are `float` here, even ones a JS source declares as
   `int` - cast internally (`int(param)`) where the body needs one (see
   `ncontour`'s `octaves` for an example). Reuse `_noise`, `_luminance`,
   `_rgbToHsv`/`_hsvToRgb` if the body needs them; `iTime`/`iResolution`
   are this project's names for what hydra.js's own generated GLSL calls
   `time`/`resolution`.

   Watch for GLSL's reserved words when naming parameters after a JS
   source's own names - `smooth`, `flat`, `precise`, and `invariant` are
   real reserved qualifiers (unlike, say, `step`, which is just a builtin
   *function* name and safe to shadow with a local parameter). `ncontour`
   ported here renames its `smooth` input to `smoothAmt` for exactly this
   reason.

2. **Add a `FnMeta` entry to `FUNCTIONS` in `eval.rs`**, matching the name,
   the chain position from the table above (`OpKind::Source`/`Geo`/`Color`/
   `Blend`/`Modulate`), and a `defaults` array in parameter order. That's
   it - `register_functions` loops over `FUNCTIONS` and calls the matching
   `register_source`/`register_geo`/`register_color`/`register_blend`/
   `register_modulate`, which registers one call-site overload per arity
   from 1 up to `defaults.len()` (so `name()`, `name(a)`, `name(a,b)`, ...
   all resolve, matching JS's own lenient/defaulted call sites).

   Each `register_*` function currently has a hard ceiling on how many
   arities it generates (`register_source` goes up to 6 as of the
   community-extension port that needed `cwarp`/`ncontour`). If your
   function has more parameters than the current ceiling, extend the
   relevant `register_*` function with one more `if n >= K` block
   (mechanical - copy the previous block's shape) rather than truncating
   your parameter list to fit.

**Verification**: `eval()` only validates the Rhai/codegen side - it never
touches OpenGL, so a real GLSL syntax mistake in `library.glsl` won't show
up in `cargo test` or `check_corpus` at all. Two ways it does show up:
- A broken function anywhere in `library.glsl` breaks *every* shader,
  including the always-on default-shader bootstrap - `cargo run --bin
  hydra` will panic immediately at startup with the exact compiler error
  and line number.
- A shader that's broken only for a specific patch (e.g. an argument
  count/order mistake between `FUNCTIONS` and the GLSL signature) shows up
  as an in-app toast + `log::error!("shader compile error: ...")` when
  evaluating that patch (§10) - so actually run the binary with a script
  exercising the new function before calling it done, the same way any
  other change here gets verified against real output.

## 12. `setFunction()` - runtime custom GLSL functions

Real hydra.js's `setFunction(descriptor)` lets a *sketch* define its own
source/coord/color/combine/combineCoord function at runtime, instead of
only using what's built in - this is what many community "paste this
shader into your sketch" extensions use. hydra-rust implements this for
real (`src/customfn.rs`), as a dynamic counterpart to §11's static,
compile-time process:

```js
setFunction({
  name: 'gradient2',
  type: 'src',          // 'src' | 'coord' | 'color' | 'combine' | 'combineCoord'
  inputs: [
    {type: 'float', name: 'speed', default: 0}
  ],
  glsl: `return vec4(sin(speed*time), st, 1.0);`
});
gradient2(0.5).out();
```

**How it works**: before anything else - even `preprocess`'s own pass
pipeline - `customfn::extract` scans the raw source text for top-level
`setFunction({...})` calls, parses out `name`/`type`/`inputs`/`glsl`, and
removes the whole call from the source (so none of the usual JS-
compatibility rewriting, or Rhai itself, ever has to understand it or
risk mangling the embedded GLSL body text). `eval()` then registers each
one as a real overload on the fresh `Engine`, exactly the way a
`FUNCTIONS` entry would (`type` maps onto `OpKind` the same way as §11's
table: `src`→Source, `coord`→Geo, `color`→Color, `combine`→Blend,
`combineCoord`→Modulate), and wraps the `glsl` body into a full function
definition using the same signature shapes as §11's table (fixed argument
names `st`/`c0`/`c1`, matching what real hydra.js's own generated GLSL
calls them) - spliced ahead of `mainImage` in whichever buffer(s)
reference it.

**Limitations** (a sketch-only, runtime process has less to work with than
the static one in §11):
- Every input is a plain `float`, regardless of its declared `type` field
  - same constraint as every other function in this project (§11's "all
    parameters are `float` here").
- `time`/`resolution` are rewritten to this project's `iTime`/
  `iResolution` names (a simple identifier rename, not a general JS-GLSL
  transpiler) so a community `glsl` body written against real hydra.js
  still compiles unmodified; anything else real hydra.js's GLSL
  environment provides that this project doesn't (e.g. other uniforms) is
  not translated.
- `setFunction(...)` must be its own statement - chaining directly off its
  return value (`setFunction({...}).out()`) isn't recognized; call the new
  function by name in a later statement instead.
- The same per-kind arity ceiling as §11's `register_*` functions applies
  (e.g. `register_blend` currently tops out at 1 extra parameter) - inputs
  beyond it won't have a matching call-site overload.
- A descriptor built from variables instead of a literal `{...}` object
  (e.g. `setFunction(myConfig)`) isn't recognized by the pre-scan and
  falls through to a harmless no-op stub (logs a warning, nothing crashes).
