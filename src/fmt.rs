//! Minimal "format code" implementation - `Ctrl`/`Cmd`+`Shift`+`F` in the
//! `hydra` binary - the Rust-native equivalent of upstream Hydra's own
//! `editor: format code`. See `format_code`'s own doc comment for exactly
//! what it does and doesn't do.

use crate::srcscan;

/// Reformats `code` by breaking any single-line method chain (e.g.
/// `osc(60).rotate(0.1).out()`) onto one call per line, indented two
/// spaces deeper than the chain's own first line - mirrors upstream
/// Hydra's `editor: format code` (`Shift`+`Ctrl`+`F`), which always
/// reformats the *entire* script, never just a selection (confirmed
/// against `hydra-synth/hydra`'s own `editor.js`: `formatCode()` calls
/// `beautify(this.cm.getValue(), ...)`, i.e. the whole document, not
/// `this.cm.getSelection()`).
///
/// Deliberately conservative, unlike `js-beautify`:
/// - Formats top-level lines independently, including lines following comments.
///   Preserves existing continuation lines and lines inside brackets.
/// - A "chain dot" is only recognized as a `.` immediately followed by
///   an identifier and then `(` - a real method call - at bracket depth
///   0, and only outside string
///   literals/comments (via `srcscan::classify`). This correctly leaves
///   decimal points (`0.5`'s `.` is never followed by an identifier),
///   property access without a call (e.g. `foo.bar` alone), and anything
///   inside a `setFunction` GLSL backtick body alone (it's always a
///   string literal, so `c0.rgb`-style GLSL swizzles are never touched).
/// - Indents with two spaces, not upstream's tabs, matching this
///   project's own existing convention (see `examples/*.hydra`).
pub fn format_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let mask = srcscan::mask_strings_and_comments(&chars);
    let n = chars.len();

    // Char-index (start, end) span of each line, `end` excluding the
    // line's own trailing `\n`.
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, n));

    let mut out = String::with_capacity(code.len() + 32);
    let mut depth = 0;
    for (index, &(start, end)) in lines.iter().enumerate() {
        out.push_str(&format_line(&chars, &mask, start, end, &mut depth));
        if index + 1 < lines.len() {
            out.push('\n');
        }
    }

    out
}

fn format_line(chars: &[char], mask: &[bool], s: usize, e: usize, depth: &mut i32) -> String {
    let indent: String = chars[s..e]
        .iter()
        .take_while(|c| **c == ' ' || **c == '\t')
        .collect();
    let continuation_indent = format!("{indent}  ");

    let is_ident_start = |c: char| c.is_alphabetic() || c == '_';
    let is_ident_continue = |c: char| c.is_alphanumeric() || c == '_';

    let mut out = String::with_capacity(e - s + 16);
    let format = *depth == 0 && chars[s..e].iter().find(|c| !c.is_whitespace()) != Some(&'.');
    let mut k = s;
    while k < e {
        let c = chars[k];
        if !mask[k] {
            match c {
                '(' | '[' | '{' => *depth += 1,
                ')' | ']' | '}' => *depth -= 1,
                '.' if format && *depth == 0 => {
                    // Only a `.identifier(` at depth 0 counts as a chain
                    // call - not a decimal point or a bare property
                    // access.
                    let mut p = k + 1;
                    if p < e && is_ident_start(chars[p]) {
                        while p < e && is_ident_continue(chars[p]) {
                            p += 1;
                        }
                        if p < e && chars[p] == '(' {
                            out.push('\n');
                            out.push_str(&continuation_indent);
                            out.push('.');
                            k += 1;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(c);
        k += 1;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::format_code;

    #[test]
    fn breaks_a_single_line_chain_onto_one_call_per_line() {
        let code = "osc(60).rotate(0.1).out()";
        assert_eq!(format_code(code), "osc(60)\n  .rotate(0.1)\n  .out()");
    }

    #[test]
    fn is_idempotent_on_an_already_broken_chain() {
        let code = "osc(60)\n  .rotate(0.1)\n  .out()";
        assert_eq!(format_code(code), code);
    }

    #[test]
    fn formats_each_blank_line_separated_block_independently() {
        let code = "osc(60).out(o0)\n\nsrc(o0).scale(1.5).out(o1)";
        assert_eq!(
            format_code(code),
            "osc(60)\n  .out(o0)\n\nsrc(o0)\n  .scale(1.5)\n  .out(o1)"
        );
    }

    #[test]
    fn preserves_blank_lines_and_trailing_comments() {
        let code = "osc(60).out() // a comment";
        assert_eq!(format_code(code), "osc(60)\n  .out() // a comment");
    }

    #[test]
    fn does_not_mistake_a_decimal_point_for_a_chain_dot() {
        let code = "rotate(0.5).out()";
        assert_eq!(format_code(code), "rotate(0.5)\n  .out()");
    }

    #[test]
    fn leaves_a_glsl_backtick_body_completely_untouched() {
        let code = "setFunction({name: 'f', type: 'color', inputs: [], glsl: `return c0.rgb.x > 0.5 ? c0 : vec4(0.0);`});";
        assert_eq!(format_code(code), code);
    }

    #[test]
    fn preserves_leading_indentation_when_breaking_an_indented_block() {
        let code = "  osc(60).out()";
        assert_eq!(format_code(code), "  osc(60)\n    .out()");
    }

    #[test]
    fn formats_chains_after_comments_and_on_adjacent_lines() {
        let code = "// title\n// author\nosc().rotate(0.1).out()\nnoise().out(o1)";
        let formatted = "// title\n// author\nosc()\n  .rotate(0.1)\n  .out()\nnoise()\n  .out(o1)";
        assert_eq!(format_code(code), formatted);
        assert_eq!(format_code(formatted), formatted);
    }

    #[test]
    fn formats_reported_gallery_script_without_changing_shader_output() {
        let code = include_str!("../examples/gallery/0E43Yh2pYh1Qem4W.hydra");
        let formatted = format_code(code);
        assert_ne!(formatted, code);
        assert!(formatted.contains("\n  .contrast(3)"));
        assert_eq!(format_code(&formatted), formatted);
        assert_eq!(
            crate::eval(code).unwrap().shaders,
            crate::eval(&formatted).unwrap().shaders,
        );
    }

    #[test]
    fn preserves_multiline_strings_comments_and_nested_calls() {
        let code = "setFunction({\nglsl: `line one\nc0.rgb.x; // .method()\nline three`\n});\n/* comment\n.fake()\n*/\nosc(\n  noise().rotate(1)\n).out()\nosc().out()";
        let expected = code.strip_suffix("osc().out()").unwrap().to_owned() + "osc()\n  .out()";
        assert_eq!(format_code(code), expected);
        assert_eq!(format_code(&expected), expected);
    }
}
