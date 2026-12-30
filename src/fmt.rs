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
///   Aligns continuation lines two spaces beyond the chain's first line.
///   Preserves intentional multiline argument lists.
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
/// - Wraps single-line call arguments beyond 80 columns, including nested calls.
///   Keeps strings and comments intact.
/// - Joins closing-only lines when their arguments already occupy one line.
pub fn format_code(code: &str) -> String {
    let code = join_split_closing_parentheses(code);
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
    let mut chain_indent = None;
    for (index, &(start, end)) in lines.iter().enumerate() {
        out.push_str(&format_line(
            &chars,
            &mask,
            start,
            end,
            &mut depth,
            &mut chain_indent,
        ));
        if index + 1 < lines.len() {
            out.push('\n');
        }
    }

    wrap_arguments(&out)
}

fn join_split_closing_parentheses(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let regions = srcscan::classify(&chars);
    let mut omitted = vec![false; chars.len()];
    let mut delimiters: Vec<(char, usize, Option<usize>)> = Vec::new();
    let mut line = 0;
    let mut previous = None;
    for (index, &c) in chars.iter().enumerate() {
        if !c.is_whitespace() {
            if let Some((_, _, first_line)) = delimiters.last_mut() {
                first_line.get_or_insert(line);
            }
            if regions[index] == srcscan::Region::Code {
                match c {
                    '(' | '[' | '{' => delimiters.push((c, line, None)),
                    ')' | ']' | '}' => {
                        if let Some(('(', opening_line, Some(first_line))) = delimiters.pop()
                            && c == ')'
                            && line == opening_line + 1
                            && first_line == opening_line
                            && let Some((last, last_line)) = previous
                            && last_line == opening_line
                            && regions[last] != srcscan::Region::Comment
                        {
                            omitted[last + 1..index].fill(true);
                        }
                    }
                    _ => {}
                }
            }
            previous = Some((index, line));
        }
        if c == '\n' {
            line += 1;
        }
    }
    chars
        .into_iter()
        .zip(omitted)
        .filter_map(|(c, omitted)| (!omitted).then_some(c))
        .collect()
}

struct Arguments {
    end: usize,
    commas: Vec<usize>,
}

fn wrap_arguments(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let mask = srcscan::mask_strings_and_comments(&chars);
    let mut out = String::with_capacity(code.len());
    let mut start = 0;
    for end in 0..=chars.len() {
        if end == chars.len() || chars[end] == '\n' {
            out.push_str(&wrap_argument_line(&chars[start..end], &mask[start..end]));
            if end < chars.len() {
                out.push('\n');
            }
            start = end + 1;
        }
    }
    out
}

fn wrap_argument_line(chars: &[char], mask: &[bool]) -> String {
    let mut delimiters: Vec<(char, usize, Vec<usize>)> = Vec::new();
    let mut calls = std::collections::BTreeMap::new();
    for (index, &c) in chars.iter().enumerate() {
        if mask[index] {
            continue;
        }
        match c {
            '(' | '[' | '{' => delimiters.push((c, index, Vec::new())),
            ',' => {
                if let Some(('(', _, commas)) = delimiters.last_mut() {
                    commas.push(index);
                }
            }
            ')' | ']' | '}' => {
                if let Some((opening, start, commas)) = delimiters.pop() {
                    if !matches!((opening, c), ('(', ')') | ('[', ']') | ('{', '}')) {
                        return chars.iter().collect();
                    }
                    let previous = chars[..start].iter().rposition(|c| !c.is_whitespace());
                    if opening == '('
                        && !commas.is_empty()
                        && previous.is_some_and(|i| {
                            !mask[i] && (chars[i].is_alphanumeric() || chars[i] == '_')
                        })
                    {
                        calls.insert(start, Arguments { end: index, commas });
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = String::with_capacity(chars.len());
    let mut indent: String = chars
        .iter()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .collect();
    let mut wrapped: Vec<(Arguments, String)> = Vec::new();
    let mut column = 0;
    let mut index = 0;
    while index < chars.len() {
        if wrapped.last().is_some_and(|(call, _)| call.end == index) {
            let (_, base) = wrapped.pop().unwrap();
            out.truncate(out.trim_end_matches([' ', '\t']).len());
            out.push('\n');
            out.push_str(&base);
            indent = base;
            column = indent.chars().count();
        }
        out.push(chars[index]);
        column += 1;
        let next_indent = if let Some(call) = calls.remove(&index)
            && column + call.end - index > 80
        {
            let next_indent = format!("{indent}  ");
            wrapped.push((call, indent.clone()));
            Some(next_indent)
        } else if wrapped.last().is_some_and(|(call, _)| {
            call.commas.binary_search(&index).is_ok()
                && chars[index + 1..call.end]
                    .iter()
                    .any(|c| !matches!(c, ' ' | '\t'))
        }) {
            Some(format!("{}  ", wrapped.last().unwrap().1))
        } else {
            None
        };
        index += 1;
        if let Some(next_indent) = next_indent {
            out.push('\n');
            out.push_str(&next_indent);
            indent = next_indent;
            column = indent.chars().count();
            while index < chars.len() && !mask[index] && matches!(chars[index], ' ' | '\t') {
                index += 1;
            }
        }
    }
    out
}

fn format_line(
    chars: &[char],
    mask: &[bool],
    s: usize,
    e: usize,
    depth: &mut i32,
    chain_indent: &mut Option<String>,
) -> String {
    let mut indent: String = chars[s..e]
        .iter()
        .take_while(|c| **c == ' ' || **c == '\t')
        .collect();
    let first = (s..e).find(|index| !chars[*index].is_whitespace());
    let continuation =
        *depth == 0 && first.is_some_and(|index| chars[index] == '.' && !mask[index]);
    if continuation {
        if let Some(base) = chain_indent.as_ref() {
            indent = format!("{base}  ");
        }
    } else if *depth == 0 && first.is_some_and(|index| !mask[index]) {
        *chain_indent = Some(indent.clone());
    }
    let continuation_indent = if continuation {
        indent.clone()
    } else {
        format!("{indent}  ")
    };

    let is_ident_start = |c: char| c.is_alphabetic() || c == '_';
    let is_ident_continue = |c: char| c.is_alphanumeric() || c == '_';

    let mut out = String::with_capacity(e - s + 16);
    let format = *depth == 0;
    let mut k = s;
    if continuation {
        out.push_str(&indent);
        k = first.unwrap();
    }
    while k < e {
        let c = chars[k];
        if !mask[k] {
            match c {
                '(' | '[' | '{' => *depth += 1,
                ')' | ']' | '}' => *depth -= 1,
                '.' if format && *depth == 0 && !(continuation && Some(k) == first) => {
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
    fn aligns_reported_gallery_chain_continuations() {
        let code = include_str!("../examples/gallery/0BAo4av6LPrksVAE.hydra");
        let formatted = format_code(code);
        assert_ne!(formatted, code);
        assert!(formatted.contains("\n  .modulateScale("), "{formatted}");
        assert_eq!(formatted.lines().next(), code.lines().next());
        assert_eq!(format_code(&formatted), formatted);
        assert_eq!(
            crate::eval(code).unwrap().shaders,
            crate::eval(&formatted).unwrap().shaders,
        );
        assert_eq!(
            format_code("  osc().color(1,1,1)\n.rotate(1).out()"),
            "  osc()\n    .color(1,1,1)\n    .rotate(1)\n    .out()",
        );
    }

    #[test]
    fn joins_reported_split_arguments_without_leaving_large_indentation() {
        let code = include_str!("../examples/gallery/0BK9iwASBoB7CJvA.hydra");
        let formatted = format_code(code);
        assert!(
            formatted.contains("\n  .modulateScale(osc(10, 30),-0.03)"),
            "{formatted}"
        );
        assert!(!formatted.contains(&" ".repeat(40)));
        assert_eq!(format_code(&formatted), formatted);
        assert_eq!(
            crate::eval(code).unwrap().shaders,
            crate::eval(&formatted).unwrap().shaders,
        );
    }

    #[test]
    fn preserves_intentional_multiline_arguments_and_comment_line_breaks() {
        for code in [
            "call(\n  1,\n  2\n)",
            "call(1, 2 // Keep the closing parenthesis outside this comment.\n)",
            "call(`first line\nsecond line`\n)",
            "call(1, 2 /* Keep this comment. */\n)",
        ] {
            assert_eq!(format_code(code), code);
        }
        assert_eq!(format_code("call(1, 2\n      )"), "call(1, 2)");
        assert_eq!(
            format_code("call(\"keep, .out()\", 'x'\n      )"),
            "call(\"keep, .out()\", 'x')"
        );
    }

    #[test]
    fn preserves_multiline_strings_comments_and_nested_calls() {
        let code = "setFunction({\nglsl: `line one\nc0.rgb.x; // .method()\nline three`\n});\n/* comment\n.fake()\n*/\nosc(\n  noise().rotate(1)\n).out()\nosc().out()";
        let expected = code.strip_suffix("osc().out()").unwrap().to_owned() + "osc()\n  .out()";
        assert_eq!(format_code(code), expected);
        assert_eq!(format_code(&expected), expected);
    }

    #[test]
    fn wraps_long_arguments_with_two_space_indentation() {
        let argument = "time / 100 + time / 200 + time / 300";
        let code = format!("osc(10).rotate({argument}, {argument}).out()");
        let expected =
            format!("osc(10)\n  .rotate(\n    {argument},\n    {argument}\n  )\n  .out()");
        assert_eq!(format_code(&code), expected);
        assert_eq!(format_code(&expected), expected);
        assert_eq!(
            crate::eval(&code).unwrap().shaders,
            crate::eval(&expected).unwrap().shaders
        );
    }

    #[test]
    fn wraps_nested_calls_without_splitting_arrays_strings_or_comments() {
        let argument = "[0.123456789, 0.234567890, 0.345678901, 0.456789012]";
        let code =
            format!("osc(1).modulate(noise({argument}, {argument}), 0.5).out() // keep, this");
        let expected = format!(
            "osc(1)\n  .modulate(\n    noise(\n      {argument},\n      {argument}\n    ),\n    0.5\n  )\n  .out() // keep, this"
        );
        assert_eq!(format_code(&code), expected);
        assert_eq!(format_code(&expected), expected);

        let code =
            format!("call(\"comma, dot.method()\", /* keep, this */ {argument}, {argument},)");
        let formatted = format_code(&code);
        assert!(formatted.contains("\"comma, dot.method()\","));
        assert!(formatted.contains(&format!("/* keep, this */ {argument},")));
        assert_eq!(format_code(&formatted), formatted);
    }

    #[test]
    fn wraps_reported_long_gallery_arguments_idempotently() {
        let code = include_str!("../examples/gallery/du8mmm3YRFykP2xB.hydra");
        let formatted = format_code(code);
        assert!(formatted.contains(".modulateScale(\n"));
        assert!(formatted.contains("\n  .contrast(0.18, 0.3, 0.1, 0.2, 0.03, 1)"));
        assert!(
            formatted
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .all(|line| line.chars().count() <= 80),
            "{formatted}"
        );
        assert_eq!(format_code(&formatted), formatted);
        let tokens = |text: &str| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        };
        assert_eq!(tokens(code), tokens(&formatted));
    }
}
