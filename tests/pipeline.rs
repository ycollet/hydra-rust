//! Integration tests for `hydra_rust::eval()`'s full JS-compatibility
//! pipeline (SPEC.md §4). Unlike each pass's own unit tests (which check
//! one pass in isolation), these exercise realistic scripts that combine
//! *several* passes at once, to catch bugs in how they compose - the kind
//! of bug a single pass's own tests can't see. `kwargs::strip_named_args`
//! shipped exactly this kind of regression during development (it
//! corrupted `function` declarations' default parameter values, since a
//! declaration's own unit tests never see it interacting with
//! `jsfunctions`); see `named_arg_call_does_not_corrupt_a_sibling_function_declaration`.

use hydra_rust::{RenderMode, eval};

fn ok_shader0(src: &str) -> String {
    match eval(src) {
        Ok(r) => r.shaders[0]
            .clone()
            .expect("buffer 0 should have been written"),
        Err(e) => panic!("eval() failed for {src:?}: {e}"),
    }
}

#[test]
fn named_parameters_have_stable_slots_and_validate_declarations() {
    let graph = eval("let f=parameter('frequency',10,1,40);osc(f).rotate(parameter('angle',0,-1,1)).out(); parameter('frequency',10,1,40);").unwrap();
    assert_eq!(graph.parameters.len(), 2);
    assert_eq!(graph.parameters[0].name, "frequency");
    assert_eq!(graph.parameters[0].default, 10.0);
    let shader = graph.shaders[0].as_ref().unwrap();
    assert!(shader.contains("iParameterValues[0]"));
    assert!(shader.contains("iParameterValues[1]"));
    for code in [
        "parameter('',1,0,2)",
        "parameter('frequency',3,0,2)",
        "parameter('frequency',1,2,0)",
        "parameter('frequency',1,1,1)",
        "parameter('frequency',true,0,2)",
        "parameter('frequency',1e100,0,2)",
        "parameter('frequency',1.00000001,0,1)",
        "parameter('frequency',1,1,1.00000001)",
        "parameter('frequency',1,0,2);parameter('frequency',1,0,3)",
    ] {
        assert!(eval(code).is_err(), "{code}");
    }
    let oversized = (0..65)
        .map(|index| format!("parameter('p{index}',0.5,0,1);"))
        .collect::<String>();
    assert!(eval(&oversized).err().unwrap().contains("limit"));
}

#[test]
fn modulation_signals_support_defaults_arithmetic_and_static_validation() {
    for signal in [
        "modulation.lfo('sine')",
        "modulation.lfo('triangle',2)",
        "modulation.lfo('saw',2,-0.25)",
        "modulation.lfo('square',2,0,'beats')",
        "modulation.envelope(0.1,0.2,1)",
        "modulation.envelope(0.1,0.2,0.3)",
        "modulation.envelope(0,0.2,1,'beats')",
        "modulation.envelope(0.1,0,1)",
        "modulation.sampleHold()",
        "modulation.sampleHold(2)",
        "modulation.sampleHold(2,7)",
        "modulation.sampleHold(2,7,'beats')",
        "modulation.drift()",
        "modulation.drift(2)",
        "modulation.drift(2,7)",
        "modulation.drift(2,7,'beats')",
        "modulation.clock()",
        "modulation.clock(2)",
        "modulation.clock(2,0.1)",
        "modulation.clock(2,0.1,'beats')",
        "(modulation.lfo('sine').range(2,10) + modulation.drift().scale(3)) / 2",
    ] {
        let shader = ok_shader0(&format!("osc({signal}).out()"));
        assert!(shader.contains("iTime"), "{signal}");
    }
    for signal in [
        "modulation.lfo('unknown')",
        "modulation.lfo('sine',0)",
        "modulation.lfo('sine',1001)",
        "modulation.lfo('sine',time)",
        "modulation.lfo('sine','fast')",
        "modulation.lfo('sine',1,0,'ticks')",
        "modulation.lfo('sine').range('low',1)",
        "modulation.lfo('sine').scale(true)",
        "modulation.envelope(0,0,1)",
        "modulation.envelope(-1,1,1)",
        "modulation.envelope(0.6,0.6,1)",
        "modulation.envelope(0.00001,0.2,1)",
        "modulation.sampleHold(1,-1)",
        "modulation.drift(1,1.5)",
        "modulation.clock(1,1.1)",
    ] {
        let error = eval(&format!("osc({signal}).out()")).err().expect(signal);
        assert!(error.contains("Modulation"), "{signal}: {error}");
    }
}

#[test]
fn runaway_rhai_execution_returns_an_error_and_does_not_poison_later_evaluations() {
    let start = std::time::Instant::now();
    let error = eval("while true {}")
        .err()
        .expect("Infinite loop must stop");
    assert!(
        error.contains("200 ms") || error.contains("operations"),
        "{error}"
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(eval("osc(10).out()").is_ok());
}

#[test]
fn tileable_wraps_the_complete_graph_and_composes_with_later_operations() {
    let shader = ok_shader0(
        "noise(5).color(1,0.5,0.2).blend(osc(12).rotate(0.3),0.4)\
         .modulate(noise(3),0.1).tileable().repeat(3,3).out()",
    );
    let sampler_start = shader.find("vec4 _n0_sample(vec2 st)").unwrap();
    let tile_start = shader.find("vec4 _n0_tile(vec2 st, float width)").unwrap();
    let sampler = &shader[sampler_start..tile_start];
    for operation in ["noise(", "color(", "blend(", "osc(", "rotate(", "modulate("] {
        assert!(sampler.contains(operation), "{shader}");
    }
    let main = &shader[shader.find("void mainImage").unwrap()..];
    assert!(main.contains("repeat(st, 3.0, 3.0"), "{shader}");
    assert!(main.contains("_n0_tile(_st"), "{shader}");
    assert!(main.contains(", 0.15)"), "{shader}");
}

#[test]
fn tileable_supports_textures_patterns_reactive_width_and_nested_graphs() {
    for code in [
        "src(o1).tileable(0.1).out()",
        "src(s0).tileable(0.1).out()",
        "text('tile').tileable(0.1).out()",
        "noise(5).tileable(() => 0.1 + 0.05 * Math.sin(time)).out()",
        "noise(5).tileable([0.1,0.2].smooth()).out()",
        "noise(5).tileable(0.1).blend(osc().tileable(0.2)).tileable().out()",
        "setFunction({name:'uvtest',type:'src',inputs:[],glsl:'return vec4(st,0.,1.);'});uvtest().tileable().out()",
    ] {
        let shader = ok_shader0(code);
        assert!(shader.contains("_sample(vec2 st)"), "{shader}");
        assert!(shader.contains("clamp(width, 0.001, 0.5)"), "{shader}");
    }
}

#[test]
fn tileable_rejects_invalid_widths_and_limits_nesting() {
    for width in ["'wide'", "true", "{}"] {
        let err = eval(&format!("noise().tileable({width}).out()"))
            .err()
            .unwrap_or_else(|| panic!("invalid width {width} should fail"));
        assert!(err.contains("tileable width"), "{err}");
    }
    for width in ["0", "-1", "2"] {
        assert!(eval(&format!("noise().tileable({width}).out()")).is_ok());
    }
    let code = format!("noise(){}.out()", ".tileable()".repeat(16));
    let err = eval(&code).err().expect("excessive nesting should fail");
    assert!(err.contains("nesting too deep"), "{err}");
}

#[cfg(feature = "fft")]
#[test]
fn audio_rhythm_signals_work_in_direct_and_arrow_parameters() {
    let shader = ok_shader0(
        "osc(10 + a.onset * 40).rotate(() => a.beat * 6.28).brightness(a.bpm / 200).out()",
    );
    for uniform in ["iAudioRhythm.x", "iAudioRhythm.y", "iAudioRhythm.z"] {
        assert!(shader.contains(uniform), "{shader}");
    }
}

#[test]
fn named_arg_call_does_not_corrupt_a_sibling_function_declaration() {
    // kwargs (named-arg stripping) and jsfunctions (default-parameter
    // shim cascade) must not interfere with each other: a named-arg call
    // to a *built-in* function, alongside a user `function` declaration
    // that also uses `name=default` syntax for an unrelated reason, in
    // the same script.
    let src = r#"
        function r(min=0,max=1) { return (min+max)/2; }
        noise(scale=10, offset=0.1).color(r(),r(),r()).out()
    "#;
    let glsl = ok_shader0(src);
    assert!(glsl.contains("noise(st, 10.0, 0.1)"), "{glsl}");
    assert!(glsl.contains("color("), "{glsl}");
}

#[test]
fn named_arrow_function_is_callable_with_real_arguments() {
    let src = r#"
        let el = (s,b,l) => shape(99,s,b);
        el(0.3,0.1,0).out()
    "#;
    let glsl = ok_shader0(src);
    assert!(glsl.contains("shape(st, 99.0, 0.3, 0.1)"), "{glsl}");
}

#[test]
fn iife_wrapped_multi_statement_sketch_still_gets_semicolons_inserted() {
    // the iife-unwrap + asi interaction: unwrapping must not leave the
    // body's own statements glued together without semicolons.
    let src = r#"
        (()=>{
            let speed = 0.1
            osc(60,speed,0).out()
        })()
    "#;
    let glsl = ok_shader0(src);
    assert!(glsl.contains("osc(st, 60.0, 0.1, 0.0)"), "{glsl}");
}

#[test]
fn default_parameter_shim_cascade_is_callable_at_every_arity() {
    let src = r#"
        function f(a,b=1,c=2) { return a+b+c; }
        solid(f(1),f(1,1),f(1,1,1)).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn ternary_inside_a_named_arrow_function_body_is_rewritten() {
    let src = r#"
        let pick = (x) => x>0.5 ? 1 : 0;
        solid(pick(0.9)).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn math_random_and_math_e_are_usable_together() {
    let src = "noise(Math.random()*10, Math.E*0.01).out()";
    let glsl = ok_shader0(src);
    assert!(glsl.contains("noise("), "{glsl}");
}

#[test]
fn ported_community_extension_functions_compose_with_blend_and_modulate() {
    let src = "osc(60).modulateScale(turb(20,0.2,4),1,1).colreflect(spiral(1,5,0.1),0.5).out()";
    let glsl = ok_shader0(src);
    assert!(glsl.contains("turb("), "{glsl}");
    assert!(glsl.contains("spiral("), "{glsl}");
    assert!(glsl.contains("colreflect("), "{glsl}");
}

#[test]
fn mandeloffs_geo_function_compiles_with_all_arities() {
    // ported from geikha/hyper-hydra (hydra-fractals.js) via a widely
    // copy-pasted setFunction() call - real hydra.js's setFunction is
    // itself a no-op here (no dynamic GLSL registration pipeline exists),
    // so this needed a real, static port like any other missing function.
    let glsl = ok_shader0("osc(60).mandeloffs().mandeloffs(0.05).mandeloffs(0.05,0.1,0.2).out()");
    assert!(glsl.contains("mandeloffs("), "{glsl}");
}

#[test]
fn multiple_buffers_are_kept_independent() {
    let src = "osc(60).out(o0)\nnoise(10).out(o1)";
    let result = eval(src).unwrap();
    let b0 = result.shaders[0].as_ref().expect("o0 written");
    let b1 = result.shaders[1].as_ref().expect("o1 written");
    assert!(b0.contains("osc("), "{b0}");
    assert!(b1.contains("noise("), "{b1}");
    assert!(result.shaders[2].is_none());
    assert!(result.shaders[3].is_none());
}

#[test]
fn render_with_no_args_shows_all_buffers() {
    let result = eval("osc(60).out()\nrender()").unwrap();
    assert_eq!(result.render_mode, RenderMode::All);
}

#[test]
fn render_with_an_arg_shows_a_single_buffer() {
    let result = eval("osc(60).out(o1)\nrender(1)").unwrap();
    assert_eq!(result.render_mode, RenderMode::Single(1));
}

#[test]
fn a_chain_with_no_source_is_a_clean_error_not_a_panic() {
    match eval("invert(1).out()") {
        Err(e) => assert!(!e.is_empty()),
        Ok(_) => panic!("expected an error for a chain with no source"),
    }
}

#[test]
fn setnearest_stub_does_not_break_the_rest_of_the_chain() {
    let src = "osc(60).out(o0)\no0.setNearest()";
    assert!(eval(src).is_ok());
}

#[test]
fn bare_inner_width_and_height_are_usable_without_a_window_prefix() {
    // in a real browser `window` is the global object, so real sketches
    // often use `innerWidth`/`innerHeight` bare, not just `window.innerWidth`
    let glsl = ok_shader0("osc(1,1,innerWidth/innerHeight).out()");
    assert!(glsl.contains("iResolution.x"), "{glsl}");
    assert!(glsl.contains("iResolution.y"), "{glsl}");
}

#[test]
fn pb_setname_and_list_are_harmless_no_ops() {
    // `pb.setName(...)`/`pb.list()` are boilerplate some external platform
    // injects when a sketch is shared - not a hydra.js API at all - and
    // must not stop the sketch's real content from evaluating.
    let src = "pb.setName(\"someone\")\npb.list()\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn destructuring_declarations_from_a_dynamic_import_are_harmless_no_ops() {
    // real sketches commonly extract named exports from a dynamically-
    // imported module (`const { name } = await import(url)`) - hydra-rust
    // has no dynamic module loading (see loadScript's own no-op
    // treatment), so whatever names would have been extracted were always
    // going to be undefined regardless of how the destructuring target
    // itself is handled.
    let src = r#"
        const { sculptToHydraRenderer } = await import("https://example.com/x.js");
        const { src, shape, ...otherControls } = strudel.controls;
        osc(60).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn a_reduce_callback_with_a_ternary_body_compiles() {
    // regression test for a real bug caught while fixing "Expecting name
    // of a variable": closurefn.rs (an earlier pass) turns a multi-param
    // arrow into a Rhai closure header (`|acc,layer,idx|`) before ternary.rs
    // runs - without treating that whole header as one atomic unit,
    // ternary.rs's own comma-boundary scan let the closure's last
    // parameter name leak into the ternary's condition text.
    let src = "let layers = [1,2,3];\nlet combined = layers.reduce((acc, layer, idx) => idx === 0 ? layer : acc + layer, 0);\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn a_brace_less_js_if_statement_compiles() {
    // real JS routinely omits `{ }` for a short guard clause (`if (t < 1)
    // return [1, 0, 0];`) - Rhai's own `if` has no bare-statement form at
    // all ("Expecting '{' to start a statement block").
    let src =
        "if (time < 1) render(o0); else if (time < 2) render(o1); else render(o2);\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn p5_global_mode_color_constructor_is_a_harmless_no_op() {
    // p5.js's global-mode `color(r,g,b[,a])`/`color(gray)` - a different
    // function from hydra's own `.color()` chain method (always
    // Node-receiver) - dispatches correctly by argument type, no
    // collision.
    let src = r#"
        let c1 = color(200);
        let c2 = color(255, 0, 0);
        let c3 = color(255, 0, 0, 128);
        osc(60).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn three_js_perspective_camera_is_a_harmless_no_op() {
    // `new THREE.PerspectiveCamera(fov, aspect, near, far)` - seen after
    // `THREE` itself degrades to a plain string (`let THREE = await
    // import(url)`, with await/import already stripped, leaving just the
    // url string as THREE's value) - so the real receiver here is a
    // string, not a Map. No 3D rendering pipeline exists here either way.
    let src = "let THREE = \"https://cdn.example.com/three.module.js\";\nlet camera = new THREE.PerspectiveCamera(75, window.innerWidth / window.innerHeight, 0.1, 1000);\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn three_js_webgl_renderer_is_a_harmless_no_op() {
    // typically constructed right alongside a PerspectiveCamera in real
    // three.js setup code - same "THREE degrades to a string" idiom.
    let src = "let THREE = \"https://cdn.example.com/three.module.js\";\nlet renderer = new THREE.WebGLRenderer({antialias: true});\nrenderer.setSize(window.innerWidth, window.innerHeight);\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn document_dom_methods_are_harmless_no_ops() {
    // real sketches commonly build an offscreen <canvas>/<img> element
    // (usually to feed a p5.js overlay) - the exact same "no Rust
    // equivalent here" situation as P5(). Each DOM method returns a
    // plain settable map so later property reads/writes on it are
    // harmless too, instead of "Variable not found"/"Function not found".
    let src = r#"
        let c = document.createElement("canvas");
        c.width = 1024;
        let img = document.getElementById("thing");
        let el = document.querySelector("canvas.bg");
        let tags = document.getElementsByTagName("canvas");
        tags[0].style;
        document.addEventListener("resize", () => {});
        osc(60).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn canvas_2d_context_methods_are_harmless_no_ops() {
    // `canvasEl.getContext("2d")` is the classic overlay-text-drawing
    // idiom (offscreen canvas + 2D context, real hydra.js has no
    // rendering pipeline for it either) - the resulting context is a
    // plain settable map (its own properties, `.fillStyle`/`.font`/...,
    // need no per-property registration), with just its own methods
    // registered as no-ops.
    let src = r#"
        let c = document.createElement("canvas");
        let ctx = c.getContext("2d");
        ctx.fillStyle = "white";
        ctx.font = "30px sans-serif";
        ctx.clearRect(0, 0, 100, 100);
        ctx.fillRect(0, 0, 100, 100);
        ctx.fillText("hi", 10, 10);
        ctx.fillText("hi", 10, 10, 50);
        ctx.strokeText("hi", 10, 10);
        ctx.save();
        ctx.translate(1, 1);
        ctx.scale(2, 2);
        ctx.restore();
        let m = ctx.measureText("hi");
        let g = ctx.createLinearGradient(0, 0, 1, 1);
        osc(60).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn canvas_extension_config_calls_are_harmless_no_ops() {
    // the `hyper-hydra` community extension exposes a top-level `canvas`
    // object real sketches configure right after loading it - not a real
    // hydra.js API at all, but common boilerplate.
    let src = "canvas.setRelativeSize(1)\ncanvas.setAlign(0.5)\ncanvas.setLinear()\ncanvas.setNearest()\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn p5_instance_and_its_common_methods_are_harmless_no_ops() {
    // p5.js is a whole separate creative-coding framework with no Rust
    // equivalent here (see README.md); a P5 instance is stood in for by a
    // plain settable map so the sketch's real hydra content downstream
    // still gets to evaluate instead of hard-failing on this boilerplate.
    let src = r#"
        let p1 = P5({mode: "WEBGL"});
        p1.hide();
        p1.show();
        p1.textSize(24);
        p1.fill(255, 0, 0);
        p1.stroke("red");
        p1.stroke(15, 252, 3);
        p1.strokeWeight(2);
        p1.textFont("Courier");
        p1.color(255, 0, 0);
        p1.color(255, 0, 0, 128);
        p1.noStroke();
        p1.noFill();
        p1.text("hi", 10, 10);
        p1.someArbitraryProperty = "anything";
        osc(60).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn arithmetic_on_an_unset_p5_instance_property_falls_back_to_zero() {
    // `p1.frameCount`/`mouseX`/etc. aren't populated with a real live
    // value (no real p5.js canvas is ever rendered here) - reading one off
    // the P5() stand-in map yields `()`, same as any other undefined JS
    // value; multiplying that by a number must not hard-fail the sketch.
    let src = r#"
        let p1 = P5({});
        let c1 = p1.frameCount * 256;
        let c2 = p1.frameCount / 30;
        let c3 = p1.frameCount + 1;
        let c4 = p1.frameCount - 1;
        osc(60).out()
    "#;
    assert!(eval(src).is_ok());
}

#[test]
fn a_chained_double_out_call_is_a_harmless_no_op() {
    // `osc(10).out(o0).out()`/`render(o0).out()` - the first `.out(...)`
    // already returns `()` (nothing further to chain), so the second
    // call's receiver is `()` rather than a Node.
    assert!(eval("osc(10).out(o0).out()").is_ok());
    assert!(eval("osc(10).out().out(o0)").is_ok());
}

#[test]
fn out_with_a_float_buffer_index_rounds_and_clamps() {
    // JS silently ignores extra arguments, so `.out(0.1,0.7,0.5)` reaches
    // the registered function as just `.out(0.1)` once argtrunc.rs has
    // already dropped the rest - a float buffer index instead of the
    // usual `o0`-`o3` int constants.
    assert!(eval("osc(10).out(1.765)").is_ok());
}

#[test]
fn a_bare_receiverless_out_call_is_a_harmless_no_op() {
    // No preceding chain at all - most plausibly leftover/broken
    // authoring rather than a real hydra.js idiom, but shouldn't take the
    // rest of the sketch down with it.
    assert!(eval("out(o0)\nosc(60).out()").is_ok());
    assert!(eval("out()\nosc(60).out()").is_ok());
}

#[test]
fn source_slot_init_with_a_dom_element_config_is_a_harmless_no_op() {
    // `sN.init({src: ...})` - not a real hydra.js API, but a pattern some
    // external platforms use to feed a p5.js canvas into a source slot.
    let src = "s0.init({src: 1});\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
#[cfg(feature = "midi")]
fn midi_note_and_cc_compile_to_the_expected_uniform_references() {
    // ported real-world hydra-midi API: note()/cc() and their chain
    // methods (.velocity()/.adsr()/.range()/.scale()/.smooth()), plus the
    // plain _note()/_cc()/_noteVelocity() forms used inside a stripped
    // `()=>` wrapper.
    let glsl =
        ok_shader0("osc(60, note(\"C4\").velocity(), cc(1).range(0,1)).luma(_note(60)*0.5).out()");
    assert!(glsl.contains("iMidiVelocity[60]"), "{glsl}");
    assert!(glsl.contains("iMidiCC[1]"), "{glsl}");
    assert!(glsl.contains("iMidiNote[60]"), "{glsl}");
}

#[test]
#[cfg(feature = "midi")]
fn midi_aftertouch_compiles_to_the_expected_uniform_references() {
    // aft(note) -> per-note polyphonic aftertouch; bare aft() -> channel-
    // wide aftertouch; _aft(...) is the plain (non-chainable) equivalent,
    // for use inside a stripped `()=>` wrapper.
    let glsl = ok_shader0("osc(60, aft(60).range(0,1), _aft()*0.5).out()");
    assert!(glsl.contains("iMidiAftertouch[60]"), "{glsl}");
    assert!(glsl.contains("iMidiChannelAftertouch"), "{glsl}");
}

#[test]
#[cfg(feature = "midi")]
fn midi_adsr_and_smooth_register_a_request_and_reference_their_own_slot() {
    use hydra_rust::eval::MidiRequest;
    let result =
        eval("solid(1, 0, note(60).adsr(50,100,0.7,300)).diff(osc(cc(1).smooth(0.2))).out()")
            .unwrap();
    let glsl = result.shaders[0].as_ref().unwrap();
    assert!(glsl.contains("iMidiEnvelope[0]"), "{glsl}");
    assert!(glsl.contains("iMidiCCSmoothed[1]"), "{glsl}");
    assert!(
        result.midi_requests.iter().any(|r| matches!(
            r,
            MidiRequest::AdsrSlot {
                slot: 0,
                note: 60,
                ..
            }
        )),
        "{:?}",
        result.midi_requests
    );
    assert!(
        result
            .midi_requests
            .iter()
            .any(|r| matches!(r, MidiRequest::SetCcSmooth { index: 1, .. })),
        "{:?}",
        result.midi_requests
    );
}

#[test]
#[cfg(feature = "midi")]
fn midi_start_requires_no_other_setup_to_evaluate() {
    // real hydra-midi requires an explicit `midi.start()` before anything
    // works; eval() itself never touches real MIDI hardware either way -
    // it only records the request (see midi.rs's MidiManager, wired up in
    // app.rs), so this is safe to run offline/in CI.
    use hydra_rust::eval::MidiRequest;
    let result = eval("midi.start().show()\nmidi.channel(0)\nosc(60).out()").unwrap();
    assert!(
        result
            .midi_requests
            .iter()
            .any(|r| matches!(r, MidiRequest::Start))
    );
    assert!(
        result
            .midi_requests
            .iter()
            .any(|r| matches!(r, MidiRequest::Show))
    );
}

#[test]
#[cfg(feature = "midi")]
fn midi_selectors_preserve_channels_devices_and_explicit_overrides() {
    use hydra_rust::{
        MidiRequest,
        midi::{InputFilter, MidiValueKind},
    };
    let result = eval(
        r#"
        midi.start({channel: 2, input: 'Keys'})
        let keys = midi.input(1).channel(3)
        osc(keys.cc(74), keys.note('C4', 4).velocity(), cc(74)).out()
        solid(_aft(60, 5, 'Pads'), note('*', '*', 0), cc(74, '*', '*')).out(o1)
    "#,
    )
    .unwrap();
    let bindings: Vec<_> = result
        .midi_requests
        .iter()
        .filter_map(|request| match request {
            MidiRequest::Bind { binding, .. } => Some(binding),
            _ => None,
        })
        .collect();
    assert!(bindings.iter().any(|b| b.kind == MidiValueKind::Cc
        && b.filter.channel == Some(3)
        && b.filter.input == InputFilter::Index(1)));
    assert!(bindings.iter().any(|b| b.kind == MidiValueKind::Velocity
        && b.filter.channel == Some(4)
        && b.filter.input == InputFilter::Index(1)));
    assert!(bindings.iter().any(|b| b.kind == MidiValueKind::Cc
        && b.filter.channel == Some(2)
        && b.filter.input == InputFilter::Name("Keys".into())));
    assert!(bindings.iter().any(|b| b.kind == MidiValueKind::Aftertouch
        && b.filter.channel == Some(5)
        && b.filter.input == InputFilter::Name("Pads".into())));
    assert!(bindings.iter().any(|b| b.kind == MidiValueKind::Note
        && b.index.is_none()
        && b.filter.input == InputFilter::Index(0)));
    assert!(result.shaders[1].as_ref().unwrap().contains("iMidiCC[74]"));
    for code in [
        "osc(cc(1, 16)).out()",
        "midi.input(-1)",
        "midi.channel(0.5)",
    ] {
        assert!(eval(code).is_err(), "{code}");
    }
}

#[test]
#[cfg(feature = "midi")]
fn midi_value_callbacks_compile_live_math_and_captured_constants() {
    let glsl = ok_shader0(
        r#"
        let gain = 3
        osc(cc(1).smooth(0.2).value(v => Math.max(v * gain + time, 0.1)).range(1, 20),
            note(60).velocity().value((v) => v * 2),
            aft(60).value(v => Math.sin(v))).out()
    "#,
    );
    for expression in [
        "iMidiCCSmoothed[1]",
        "iMidiVelocity[60]",
        "iMidiAftertouch[60]",
        "iTime",
        "max(",
        "sin(",
        "3.0",
    ] {
        assert!(glsl.contains(expression), "{expression}: {glsl}");
    }
    for callback in [
        "v => { return v * 2; }",
        "v => random()",
        "v => midi.start()",
        "v => v > 0.5",
        "v => (gain = 2)",
    ] {
        assert!(
            eval(&format!("let gain = 1; osc(cc(1).value({callback})).out()")).is_err(),
            "{callback}"
        );
    }
    assert!(eval("osc(cc(1).value((/* input */ v) => v * 2)).out()").is_ok());
    for factor in ["'oops'", "time", "-0.1", "1.1"] {
        assert!(
            eval(&format!("osc(cc(1).smooth({factor})).out()")).is_err(),
            "{factor}"
        );
    }
}

#[test]
#[cfg(feature = "midi")]
fn midi_filtered_bindings_deduplicate_and_report_pool_exhaustion() {
    use hydra_rust::MidiRequest;
    let result = eval("osc(cc(74, 2), cc(74, 2), cc(74, 3)).out()").unwrap();
    assert_eq!(
        result
            .midi_requests
            .iter()
            .filter(|r| matches!(r, MidiRequest::Bind { .. }))
            .count(),
        2
    );
    let values = (0..65)
        .map(|index| format!("let v{index} = cc({index}, 2);"))
        .collect::<String>();
    assert!(
        eval(&values)
            .err()
            .unwrap()
            .contains("at most 64 filtered MIDI values")
    );
    let envelopes = (0..17)
        .map(|index| format!("let v{index} = note({index}).adsr(0, 0, 1, 0);"))
        .collect::<String>();
    assert!(
        eval(&envelopes)
            .err()
            .unwrap()
            .contains("at most 16 MIDI envelopes")
    );
}

#[test]
#[cfg(feature = "midi")]
fn midi_show_and_hide_queue_requests_without_touching_real_midi() {
    use hydra_rust::eval::MidiRequest;
    let result = eval("midi.hide()\nosc(60).out()").unwrap();
    assert!(
        result
            .midi_requests
            .iter()
            .any(|r| matches!(r, MidiRequest::Hide))
    );
    assert!(
        !result
            .midi_requests
            .iter()
            .any(|r| matches!(r, MidiRequest::Show))
    );
}

#[test]
#[cfg(feature = "audio")]
fn audio_show_and_hide_queue_requests_without_touching_the_microphone() {
    // eval() never opens the microphone itself either way (see
    // audio.rs's AudioManager::ensure_started, only called from app.rs) -
    // a.show()/a.hide() just toggle the host's FFT overlay, recorded here
    // the same way the a.set*() setters already are.
    use hydra_rust::eval::AudioRequest;
    let result = eval("a.show()\nosc(60, 0.1, a.fft[0]).out()").unwrap();
    assert!(
        result
            .audio_requests
            .iter()
            .any(|r| matches!(r, AudioRequest::Show))
    );

    let result = eval("a.hide()\nosc(60).out()").unwrap();
    assert!(
        result
            .audio_requests
            .iter()
            .any(|r| matches!(r, AudioRequest::Hide))
    );
}

#[test]
#[cfg(feature = "fft")]
fn onset_controls_validate_settings_and_queue_requests() {
    use hydra_rust::{AudioRequest, audio::OnsetProperty};
    let result = eval(
        "a.setOnsetThreshold(3.5);a.setOnsetMinFlux(0.02);a.setOnsetMinInterval(0.3);osc(a.onset).out()",
    )
    .unwrap();
    for (request, (property, value)) in result.audio_requests.iter().zip([
        (OnsetProperty::Threshold, 3.5),
        (OnsetProperty::MinFlux, 0.02),
        (OnsetProperty::MinInterval, 0.3),
    ]) {
        assert!(matches!(
            request, AudioRequest::SetOnset { property: actual_property, value: actual_value }
            if *actual_property == property && *actual_value == value
        ));
    }
    assert_eq!(result.audio_requests.len(), 3);
    for code in [
        "a.setOnsetThreshold(0)",
        "a.setOnsetThreshold(-1)",
        "a.setOnsetMinFlux(-0.1)",
        "a.setOnsetMinInterval(-0.1)",
        "a.setOnsetThreshold('bad')",
        "a.setOnsetMinFlux(time)",
        "a.setOnsetMinInterval(1e100)",
    ] {
        assert!(eval(code).is_err(), "{code}");
    }
    assert!(eval("a.setOnsetMinFlux(0);a.setOnsetMinInterval(0)").is_ok());
}

#[test]
#[cfg(feature = "fft")]
fn audio_bin_settings_support_nested_reads_and_writes() {
    use hydra_rust::{AudioRequest, audio::BinProperty};
    let result = eval(
        r#"
        a.setBins(8)
        a.setCutoff(0.1)
        a.settings[5].cutoff = 0.3
        a.settings[5].scale = 2
        a.settings[5].smooth = a.settings[4].smooth / 2
        osc(a.settings[5].scale, 0.1, a.fft[5]).out()
    "#,
    )
    .unwrap();
    assert!(result.shaders[0].as_ref().unwrap().contains("osc(st, 2.0,"));
    assert!(result.audio_requests.iter().any(|request| matches!(
        request, AudioRequest::SetBin { index: 5, property: BinProperty::Smooth, value }
        if (*value - 0.2).abs() < 1e-6
    )));
    for code in [
        "a.settings[-1].cutoff = 0",
        "a.settings[4].scale = 2",
        "a.settings[0].smooth = time",
    ] {
        assert!(eval(code).is_err(), "{code}");
    }
    let mut analyzer = hydra_rust::audio::AudioAnalyzer::new();
    analyzer.set_scale(3.0);
    analyzer.set_bins(8);
    let result = hydra_rust::eval_with_audio_settings(
        "a.settings[5].smooth = 0.1; osc(a.settings[5].scale, a.settings.length).out()",
        analyzer.settings(),
    )
    .unwrap();
    assert!(
        result.shaders[0]
            .as_ref()
            .unwrap()
            .contains("osc(st, 3.0, 8.0,")
    );
}

#[test]
fn ranged_random_and_mixed_numeric_math_calls_are_accepted() {
    // real JS's Math.random()/Math.pow() etc. tolerate any argument types
    // real hydra.js sketches occasionally pass (Math.random() takes none
    // at all but silently ignores extras; Math.pow accepts any numerics).
    let src = "noise(pow(2, 3), random(0, 1)).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn stroke_text_variants_render_outlines_and_accept_existing_config() {
    let fill = eval("text('hi').out()").unwrap().text_data.unwrap();
    let stroke = eval("strokeText('hi').out()").unwrap().text_data.unwrap();
    assert_ne!(fill.pixels, stroke.pixels);
    let combined = eval("fillStrokeText('hi', hydraText).out()")
        .unwrap()
        .text_data
        .unwrap();
    let reversed = eval("strokeFillText('hi').out()")
        .unwrap()
        .text_data
        .unwrap();
    assert_ne!(fill.pixels, combined.pixels);
    assert_eq!(combined.pixels, reversed.pixels);
    for call in [
        "strokeText('hi')",
        "fillStrokeText('hi', hydraText)",
        "strokeFillText('hi')",
    ] {
        assert!(eval(&format!("solid(0,0,0,1).diff({call}).out()")).is_ok());
    }
}

#[test]
fn screencap_requests_are_coalesced_and_not_sticky() {
    assert!(
        eval("screencap(); screencap(); solid(1,0,0).out()")
            .unwrap()
            .screencap
    );
    assert!(eval("screencap()").unwrap().screencap);
    assert!(!eval("solid(1,0,0).out()").unwrap().screencap);
    assert!(eval("screencap(); notARealFunction()").is_err());
}

#[test]
fn text_settings_apply_globals_and_per_call_overrides_without_leaking() {
    let pixels = |code: &str| eval(code).unwrap().text_data.unwrap().pixels;
    let small = pixels("text('O', {fontSize: 64}).out()");
    assert_eq!(pixels("hydraText.fontSize = 64; text('O').out()"), small);
    assert_eq!(
        pixels("hydraText.fontSize = 128; text('O', {fontSize: 64}).out()"),
        small
    );
    assert_eq!(
        pixels("hydraText.fontSize = 64; text('O', {fontSize: 128}); text('O').out()"),
        small
    );
    assert_eq!(pixels("hydraText = {fontSize: 64}; text('O').out()"), small);
    assert_eq!(
        pixels("hydraText.font = 'serif'; text('O', {fontSize: 64}).out()"),
        small
    );
    assert_ne!(pixels("text('O').out()"), small);
    assert_eq!(
        pixels("hydraText.fontSize = 64; text('O', hydraText).out()"),
        small
    );
}

#[test]
fn text_size_units_and_percentage_strokes_resolve_consistently() {
    let pixels = |code: &str| eval(code).unwrap().text_data.unwrap().pixels;
    let small = pixels("text('O', {fontSize: 64}).out()");
    for size in ["'64px'", "'64'", "64.0"] {
        assert_eq!(
            pixels(&format!("text('O', {{fontSize: {size}}}).out()")),
            small
        );
    }
    let auto = pixels("text('O').out()");
    assert_eq!(pixels("text('O', {fontSize: '100%'}).out()"), auto);
    assert_eq!(pixels("text('O', {fontSize: 'auto'}).out()"), auto);
    let half = pixels("text('O', {fontSize: '50%'}).out()");
    assert!(
        half.chunks(4).filter(|p| p[3] > 0).count() < auto.chunks(4).filter(|p| p[3] > 0).count()
    );
    assert_eq!(
        pixels("hydraText.fontSize = 100; hydraText.lineWidth = '8%'; strokeText('O').out()"),
        pixels("strokeText('O', {fontSize: '100px', lineWidth: 8}).out()")
    );
    assert_eq!(
        pixels(
            "hydraText.lineWidth = 20; strokeText('O', {fontSize: 100, lineWidth: '8px'}).out()"
        ),
        pixels("strokeText('O', {fontSize: 100, lineWidth: 8}).out()")
    );
}

#[test]
fn fractional_zero_and_wide_text_strokes_are_supported() {
    let pixels = |code: &str| eval(code).unwrap().text_data.unwrap().pixels;
    let mut previous = 0u64;
    for width in ["0.5", "1.5", "8", "'200%'"] {
        let frame = pixels(&format!(
            "strokeText('O', {{fontSize: 100, lineWidth: {width}}}).out()"
        ));
        let coverage: u64 = frame.chunks(4).map(|p| u64::from(p[3])).sum();
        assert!(coverage > previous, "{width}");
        previous = coverage;
    }
    assert!(
        pixels("strokeText('O', {lineWidth: 0}).out()")
            .iter()
            .all(|v| *v == 0)
    );
    assert_eq!(
        pixels("fillStrokeText('O', {lineWidth: 0}).out()"),
        pixels("text('O').out()")
    );
}

#[test]
fn invalid_text_settings_use_defaults() {
    let defaults = eval("strokeText('O').out()")
        .unwrap()
        .text_data
        .unwrap()
        .pixels;
    for config in [
        "{fontSize: 0}",
        "{fontSize: -1}",
        "{fontSize: 4097}",
        "{fontSize: 'bad'}",
        "{fontSize: true}",
        "{fontSize: time}",
        "{fontSize: '1e40%'}",
        "{lineWidth: -1}",
        "{lineWidth: 'auto'}",
        "{lineWidth: 'bad'}",
        "{lineWidth: time}",
        "true",
    ] {
        let result = eval(&format!("strokeText('O', {config}).out()"))
            .unwrap()
            .text_data
            .unwrap();
        assert!(result.pixels == defaults, "{config}");
    }
    let expected = eval("strokeText('O', {fontSize: 64}).out()")
        .unwrap()
        .text_data
        .unwrap();
    let actual =
        eval("hydraText.fontSize = 64; hydraText.lineWidth = '-5%'; strokeText('O').out()")
            .unwrap()
            .text_data
            .unwrap();
    assert!(
        actual.pixels == expected.pixels,
        "an invalid width must not reset a valid font size"
    );
}

#[test]
fn comma_tuple_call_argument_collapses_to_its_last_value() {
    // real sketches very commonly write this exact shape, plausibly
    // meaning an array `[a,b]` - but real JS's comma operator actually
    // just discards `0.01` and keeps `0.2`, so that's what this compiles.
    let glsl = ok_shader0("shape(4, (0.01, 0.2), 1).out()");
    assert!(glsl.contains("shape(st, 4.0, 0.2, 1.0)"), "{glsl}");
}

#[test]
fn arrow_function_parameter_lists_survive_comma_tuple_handling() {
    // the exact ambiguity commaexpr and arrowfn/arrow.rs must agree on:
    // both a real tuple and an arrow's own params are `(a, b)`.
    let glsl = ok_shader0("let f = (a,b) => a+b;\nsolid(f(0.2,0.3)).out()");
    assert!(glsl.contains("solid("), "{glsl}");
}

#[test]
fn object_literal_call_arguments_no_longer_hard_parse_error() {
    // real sketches pass these to calls hydra-rust doesn't implement for
    // real (p5.js/Three.js/canvas interop, here stood in for by the
    // fictitious `notARealFunction`) - once the object literal itself
    // parses as an (unused) Rhai map, the failure becomes an ordinary
    // "function not found" instead of the syntax error that used to abort
    // the whole script at this line.
    let err = match eval("notARealFunction({src: 1, default: 2})") {
        Err(e) => e,
        Ok(_) => panic!("expected `notARealFunction` to be an unregistered function"),
    };
    assert!(!err.contains("Syntax error"), "{err}");
}

#[test]
fn destructured_reactive_arrow_still_works_alongside_object_literals() {
    // the exact ambiguity objlit and arrow.rs must agree on: both are a
    // `{` immediately preceded by `(`.
    let glsl = ok_shader0("noise(10, ({time})=>Math.sin(time)*3).out()");
    assert!(glsl.contains("noise("), "{glsl}");
}

#[test]
#[cfg(feature = "image_url")]
fn init_image_queues_a_source_request_without_touching_the_network() {
    // eval() itself never performs the actual fetch - it only records the
    // request for the app to act on (see imageload.rs) - so this is safe
    // to run offline/in CI.
    use hydra_rust::eval::SourceRequest;
    let result = eval("s0.initImage(\"https://example.com/pic.png\").out()").unwrap();
    assert_eq!(result.source_requests.len(), 1);
    match &result.source_requests[0] {
        SourceRequest::InitImage { slot, url } => {
            assert_eq!(*slot, 0);
            assert_eq!(url.as_str(), "https://example.com/pic.png");
        }
        #[allow(unreachable_patterns)]
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
#[cfg(feature = "screen")]
fn init_screen_queues_validated_requests_without_starting_capture() {
    use hydra_rust::SourceRequest;
    for (code, slot, screen_index) in [
        ("s0.initScreen().out()", 0, 0),
        ("s2.initScreen(1).out()", 2, 1),
    ] {
        let result = eval(code).unwrap();
        assert!(matches!(result.source_requests.as_slice(),
            [SourceRequest::InitScreen { slot: actual_slot, screen_index: actual_screen }]
                if *actual_slot == slot && *actual_screen == screen_index));
        assert_eq!(
            result.shaders,
            eval(&format!("src(s{slot}).out()")).unwrap().shaders
        );
    }
    for code in [
        "o0.initScreen()",
        "s0.initScreen(-1)",
        "s0.initScreen(0.5)",
        "s0.initScreen(4294967296)",
    ] {
        assert!(eval(code).is_err(), "{code}");
    }
    assert!(eval("osc().out()").unwrap().source_requests.is_empty());
}

#[test]
#[cfg(feature = "image_url")]
fn init_gif_queues_a_source_request_without_touching_the_network() {
    // same "eval() never touches the network" guarantee as initImage -
    // the actual fetch+decode happens in imageload.rs's ImageManager,
    // wired up in app.rs, well after eval() has already returned.
    use hydra_rust::eval::SourceRequest;
    let result = eval("s1.initGif(\"https://example.com/anim.gif\").out()").unwrap();
    assert_eq!(result.source_requests.len(), 1);
    match &result.source_requests[0] {
        SourceRequest::InitGif { slot, url } => {
            assert_eq!(*slot, 1);
            assert_eq!(url.as_str(), "https://example.com/anim.gif");
        }
        #[allow(unreachable_patterns)]
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
#[cfg(feature = "video")]
fn init_video_queues_a_source_request_without_touching_ffmpeg() {
    // same "eval() never touches the network/an external process"
    // guarantee as initImage/initGif - the actual ffmpeg subprocess is
    // spawned by video.rs's VideoManager, wired up in app.rs, well after
    // eval() has already returned.
    use hydra_rust::eval::SourceRequest;
    let result = eval("s2.initVideo(\"https://example.com/clip.mp4\").out()").unwrap();
    assert_eq!(result.source_requests.len(), 1);
    match &result.source_requests[0] {
        SourceRequest::InitVideo { slot, url } => {
            assert_eq!(*slot, 2);
            assert_eq!(url.as_str(), "https://example.com/clip.mp4");
        }
        #[allow(unreachable_patterns)]
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
fn smooth_and_fit_pattern_calls_compile_to_valid_glsl() {
    // .smooth() interpolates between array entries over time; .fit()
    // remaps the array's own value range - both must compile cleanly
    // whether chained onto a bare array or onto each other.
    let glsl = ok_shader0("osc(60, [0.1, 0.5, 0.9].smooth().fit(0, 1), 0).out()");
    assert!(glsl.contains("step("), "{glsl}");
    assert!(glsl.contains("iTempo"), "{glsl}");
}

#[test]
fn array_reduce_with_a_multi_param_arrow_callback_compiles() {
    // real sketches commonly use JS's generic Array.reduce()/map() with an
    // arrow callback for one-time setup computation (palette generation,
    // an audio-FFT sum) - nothing to do with hydra's own chain API. Rhai
    // has no `=>` syntax at all, but does have its own closure syntax that
    // `Array::reduce` already accepts directly.
    let src = "let s = [1,2,3].reduce((a,b) => a+b, 0);\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
fn hydratext_config_assignments_are_harmless_no_ops() {
    // the hydra-text.js community extension's config object - real
    // sketches set arbitrary properties on it before calling the
    // extension's own (unsupported) text-rendering function.
    let src = "hydraText.font = \"serif\";\nhydraText.lineWidth = \"2%\";\nosc(60).out()";
    assert!(eval(src).is_ok());
}

#[test]
#[cfg(feature = "stream")]
fn init_stream_queues_a_source_request_without_touching_the_network() {
    // same "eval() never touches the network/an external process" guarantee
    // as initImage/initGif/initVideo - the actual WebRTC connection is
    // established by stream.rs's StreamManager, wired up in app.rs, well
    // after eval() has already returned.
    use hydra_rust::eval::SourceRequest;
    let result = eval("s1.initStream(\"127.0.0.1:9000\").out()").unwrap();
    assert_eq!(result.source_requests.len(), 1);
    match &result.source_requests[0] {
        SourceRequest::InitStream { slot, addr } => {
            assert_eq!(*slot, 1);
            assert_eq!(addr.as_str(), "127.0.0.1:9000");
        }
        #[allow(unreachable_patterns)]
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
#[cfg(feature = "stream")]
fn broadcast_stream_and_stop_broadcast_queue_requests() {
    // same "eval() never touches the network" guarantee - the actual TCP
    // listen/WebRTC connection is established by broadcast.rs's
    // BroadcastManager, wired up in app.rs, well after eval() returns.
    use hydra_rust::eval::BroadcastRequest;
    let result = eval("broadcastStream(9000)\nosc(60).out()").unwrap();
    assert!(matches!(
        result.broadcast_request,
        Some(BroadcastRequest::Start(9000))
    ));

    let result = eval("stopBroadcast()\nosc(60).out()").unwrap();
    assert!(matches!(
        result.broadcast_request,
        Some(BroadcastRequest::Stop)
    ));

    // a script that calls neither leaves it None, not a leftover value from
    // some previous evaluation - PatchState is fresh every eval() call.
    let result = eval("osc(60).out()").unwrap();
    assert!(result.broadcast_request.is_none());
}

#[test]
fn set_resolution_with_static_args_sets_a_render_resolution_override() {
    let result = eval("setResolution(320, 240)\nosc(60).out()").unwrap();
    assert_eq!(result.render_resolution, Some((320, 240)));
}

#[test]
fn set_resolution_with_a_reactive_arg_is_treated_as_no_override() {
    // window.innerWidth/innerHeight compile to a reactive GLSL expression,
    // not a plain number - there's no per-frame callback to re-evaluate it
    // against, so this must NOT be mistaken for a real (0, 0) override.
    let result =
        eval("setResolution(window.innerWidth, window.innerHeight)\nosc(60).out()").unwrap();
    assert!(result.render_resolution.is_none());
}

#[test]
fn set_nearest_and_set_mode_record_the_requested_buffer_filter() {
    use hydra_rust::eval::BufferFilter;
    let result = eval("o0.setNearest()\no1.setMode(\"nearest\")\nosc(60).out()").unwrap();
    assert_eq!(result.buffer_filter[0], Some(BufferFilter::Nearest));
    assert_eq!(result.buffer_filter[1], Some(BufferFilter::Nearest));
    assert_eq!(result.buffer_filter[2], None);
    assert_eq!(result.buffer_filter[3], None);
}

#[test]
fn set_mode_with_an_unrecognized_string_is_ignored_not_a_hard_error() {
    let result = eval("o0.setMode(\"blah\")\nosc(60).out()").unwrap();
    assert!(result.buffer_filter[0].is_none());
}
#[test]
fn repeated_shader_work_is_bounded_before_shader_compilation() {
    let accepted = format!("noise(2){}.out()", ".tileable(0.15)".repeat(4));
    assert!(hydra_rust::eval(&accepted).is_ok());
    let rejected = format!("noise(2){}.out()", ".tileable(0.15)".repeat(5));
    let error = hydra_rust::eval(&rejected).err().unwrap();
    assert!(error.contains("Shader work budget"), "{error}");
    let texture = format!("osc(noise(2){}).out()", ".tileable(0.15)".repeat(4));
    assert!(
        hydra_rust::eval(&texture)
            .err()
            .unwrap()
            .contains("Shader work budget")
    );
}

#[test]
fn adjacent_effects_share_targets_but_intervening_operations_keep_their_passes() {
    let compact = hydra_rust::eval("noise(2).blur(1).sharpen(1).sobel(1).emboss(1).out()").unwrap();
    assert_eq!(compact.render_plan.passes.len(), 5);
    let separated = hydra_rust::eval("noise(2).blur(1).invert().sharpen(1).out()").unwrap();
    assert_eq!(separated.render_plan.passes.len(), 4);
    let sampling = hydra_rust::eval("setRegionSampling(10,true);noise(2).out()").unwrap();
    assert_eq!(sampling.region_sampling.rate, 10.0);
    assert!(sampling.region_sampling.asynchronous);
    assert!(hydra_rust::eval("setRegionSampling(-1.0,true);noise(2).out()").is_err());
}
