//! Small display-only normalizer for the common TeX fragments AI answers use.
//!
//! This deliberately is not a TeX parser: unknown commands stay intact, and
//! callers keep source text for copy, prompts, persistence, and export.

/// Make a small, safe subset of inline TeX legible in flat Slint text.
#[must_use]
pub fn normalize_math_display(input: &str) -> String {
    if !has_math_delimiter(input) {
        return if looks_like_bare_math(input) {
            normalize_math_fragment(input)
        } else {
            input.to_string()
        };
    }
    let mut out = String::with_capacity(input.len());
    let mut plain_start = 0;
    let mut index = 0;

    while index < input.len() {
        if starts_url(input, index) {
            out.push_str(&input[plain_start..index]);
            let end = url_end(input, index);
            out.push_str(&input[index..end]);
            index = end;
            plain_start = end;
            continue;
        }
        if let Some((open, close)) = delimiter_at(input, index) {
            let inner_start = index + open.len();
            if let Some(relative_end) = input[inner_start..].find(close) {
                let inner_end = inner_start + relative_end;
                let inner = &input[inner_start..inner_end];
                if looks_like_delimited_math(inner) {
                    out.push_str(&input[plain_start..index]);
                    out.push_str(&normalize_math_fragment(inner));
                    index = inner_end + close.len();
                    plain_start = index;
                    continue;
                }
            } else if looks_like_math(&input[inner_start..]) {
                // An unfinished math delimiter is safer and more useful verbatim.
                return input.to_string();
            }
        }
        let Some(ch) = input[index..].chars().next() else {
            break;
        };
        index += ch.len_utf8();
    }
    out.push_str(&input[plain_start..]);
    out
}

/// Normalize a fragment already known to be math (for pulldown-cmark math events).
#[must_use]
pub(crate) fn normalize_math_fragment(input: &str) -> String {
    if let Some(matrix) = normalize_matrices(input) {
        return matrix;
    }
    let restored_case_rows = (input.contains("\\begin{cases}") && !input.contains("\\\\"))
        .then(|| restore_case_rows(input));
    let input = restored_case_rows.as_deref().unwrap_or(input);
    let mut out = String::with_capacity(input.len());
    push_normalized(&mut out, input);
    out
}

fn restore_case_rows(input: &str) -> String {
    const BEGIN: &str = "\\begin{cases}";
    const END: &str = "\\end{cases}";
    let Some(begin) = input.find(BEGIN) else {
        return input.to_string();
    };
    let body_start = begin + BEGIN.len();
    let Some(relative_end) = input[body_start..].find(END) else {
        return input.to_string();
    };
    let body_end = body_start + relative_end;
    let body = &input[body_start..body_end];
    let mut restored = String::with_capacity(input.len() + 4);
    restored.push_str(&input[..body_start]);

    let mut index = 0;
    while index < body.len() {
        let rest = &body[index..];
        if let Some(after_slash) = rest.strip_prefix('\\') {
            let command_end = after_slash
                .char_indices()
                .find_map(|(offset, ch)| (!ch.is_ascii_alphabetic()).then_some(offset))
                .unwrap_or(after_slash.len());
            let command = &after_slash[..command_end];
            let is_tex_command = named_symbol(command).is_some()
                || matches!(
                    command,
                    "frac"
                        | "sqrt"
                        | "left"
                        | "right"
                        | "big"
                        | "bigl"
                        | "bigr"
                        | "quad"
                        | "qquad"
                        | "sin"
                        | "cos"
                        | "tan"
                        | "log"
                        | "ln"
                        | "exp"
                        | "text"
                        | "mathrm"
                        | "mathbf"
                        | "operatorname"
                );
            if is_tex_command {
                restored.push('\\');
            } else {
                restored.push_str("\\\\");
            }
            index += 1;
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        restored.push(ch);
        index += ch.len_utf8();
    }
    restored.push_str(&input[body_end..]);
    restored
}

/// Matrix environments and the brackets shown in their place. `vmatrix` is a determinant.
const MATRIX_ENVIRONMENTS: [(&str, &str, &str); 4] = [
    ("pmatrix", "(", ")"),
    ("bmatrix", "[", "]"),
    ("vmatrix", "|", "|"),
    ("matrix", "", ""),
];

/// Where a matrix environment begins, where its body begins, and its name and brackets.
type MatrixStart = (usize, usize, &'static str, &'static str, &'static str);

/// The first matrix environment in `text`.
fn next_matrix(text: &str) -> Option<MatrixStart> {
    let mut first: Option<MatrixStart> = None;
    for (name, open, close) in MATRIX_ENVIRONMENTS {
        let marker = format!("\\begin{{{name}}}");
        let Some(begin) = text.find(&marker) else {
            continue;
        };
        if first.is_none_or(|(found, ..)| begin < found) {
            first = Some((begin, begin + marker.len(), name, open, close));
        }
    }
    first
}

fn normalize_matrices(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut found = false;

    while let Some((begin, body_start, name, open, close)) = next_matrix(rest) {
        let end_marker = format!("\\end{{{name}}}");
        let Some(relative_end) = rest[body_start..].find(&end_marker) else {
            break;
        };
        let body_end = body_start + relative_end;

        found = true;
        push_normalized(&mut out, &rest[..begin]);
        out.push_str(open);
        let body = &rest[body_start..body_end];
        // Outside a math delimiter CommonMark unescapes TeX's `\\` row
        // separator to `\ ` before this display-only pass sees it.
        let body = if body.contains("\\\\") {
            body.to_string()
        } else {
            body.replace("\\ ", "\\\\ ")
        };
        for (row_index, row) in body.split("\\\\").enumerate() {
            if row_index > 0 {
                out.push('\n');
                out.push_str("  ");
            }
            for (cell_index, cell) in row.trim().split('&').enumerate() {
                if cell_index > 0 {
                    out.push_str("  ");
                }
                push_normalized(&mut out, cell.trim());
            }
        }
        out.push_str(close);
        rest = &rest[body_end + end_marker.len()..];
    }

    if found {
        push_normalized(&mut out, rest);
        Some(out)
    } else {
        None
    }
}

fn has_math_delimiter(input: &str) -> bool {
    input.contains('$') || input.contains("\\(") || input.contains("\\[")
}

fn looks_like_bare_math(text: &str) -> bool {
    !text.contains("https://")
        && !text.contains("http://")
        && !text.contains('?')
        && !text.contains('/')
        && text.contains('=')
        && looks_like_math(text)
}

pub(crate) fn looks_like_delimited_math(text: &str) -> bool {
    looks_like_math(text)
        || text
            .trim()
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() && text.trim().chars().count() == 1)
}

fn starts_url(input: &str, index: usize) -> bool {
    input[index..].starts_with("https://") || input[index..].starts_with("http://")
}

fn url_end(input: &str, index: usize) -> usize {
    input[index..]
        .char_indices()
        .find_map(|(offset, ch)| ch.is_whitespace().then_some(index + offset))
        .unwrap_or(input.len())
}

fn delimiter_at(input: &str, index: usize) -> Option<(&'static str, &'static str)> {
    let rest = &input[index..];
    if rest.starts_with("$$") {
        Some(("$$", "$$"))
    } else if rest.starts_with("\\[") {
        Some(("\\[", "\\]"))
    } else if rest.starts_with("\\(") {
        Some(("\\(", "\\)"))
    } else if rest.starts_with('$') {
        Some(("$", "$"))
    } else {
        None
    }
}

pub(crate) fn looks_like_math(text: &str) -> bool {
    well_formed_fragment(text)
        && (text.contains('\\')
            || text.contains('_')
            || text.contains('^')
            || (text.contains('=') && !looks_like_numeric_amounts(text)))
}

fn well_formed_fragment(text: &str) -> bool {
    let mut depth = 0_usize;
    for ch in text.chars() {
        match ch {
            '{' => depth += 1,
            '}' if depth == 0 => return false,
            '}' => depth -= 1,
            _ => {}
        }
    }
    if depth != 0 {
        return false;
    }

    let mut index = 0;
    while index < text.len() {
        let Some(ch) = text[index..].chars().next() else {
            break;
        };
        index += ch.len_utf8();
        if !matches!(ch, '_' | '^') {
            continue;
        }
        let rest = &text[index..];
        if let Some(braced) = rest.strip_prefix('{') {
            if braced.find('}').is_none_or(|closing| closing == 0) {
                return false;
            }
        } else if rest
            .chars()
            .next()
            .is_none_or(|next| next.is_whitespace() || matches!(next, '_' | '^' | '}'))
        {
            return false;
        }
    }
    true
}

fn looks_like_numeric_amounts(text: &str) -> bool {
    let Some((left, right)) = text.split_once('=') else {
        return false;
    };
    [left, right].into_iter().all(|amount| {
        let amount = amount.trim();
        !amount.is_empty()
            && amount
                .chars()
                .all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ',' | ' '))
    })
}

fn push_normalized(out: &mut String, text: &str) {
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        if rest.starts_with("\\\\") {
            out.push('\n');
            out.push_str("  ");
            index += 2;
            continue;
        }
        if rest.starts_with("\\,") || rest.starts_with("\\;") || rest.starts_with("\\!") {
            out.push(' ');
            index += 2;
            continue;
        }
        if rest.starts_with('\\') {
            let command_start = index + 1;
            let command_end = text[command_start..]
                .char_indices()
                .find_map(|(offset, ch)| {
                    (!ch.is_ascii_alphabetic()).then_some(command_start + offset)
                })
                .unwrap_or(text.len());
            if command_end > command_start {
                let command = &text[command_start..command_end];
                if let Some(symbol) = named_symbol(command) {
                    out.push_str(symbol);
                    index = command_end;
                    continue;
                }
                if command == "frac" {
                    if let Some((numerator, after_numerator)) = tex_argument_at(text, command_end) {
                        if let Some((denominator, end)) = tex_argument_at(text, after_numerator) {
                            out.push('(');
                            push_normalized(out, numerator);
                            out.push_str(")/(");
                            push_normalized(out, denominator);
                            out.push(')');
                            index = end;
                            continue;
                        }
                    }
                } else if command == "sqrt" {
                    if let Some((radicand, end)) = tex_argument_at(text, command_end) {
                        out.push_str("√(");
                        push_normalized(out, radicand);
                        out.push(')');
                        index = end;
                        continue;
                    }
                } else if let Some(mark) = accent_mark(command) {
                    if let Some((base, end)) = tex_argument_at(text, command_end) {
                        push_accented(out, base, mark);
                        index = end;
                        continue;
                    }
                } else if command == "vec" {
                    // The combining arrow (U+20D7) is blank in the app font, so a vector is
                    // written as a function, like `√(x)`.
                    if let Some((base, end)) = tex_argument_at(text, command_end) {
                        out.push_str("vec(");
                        push_normalized(out, base);
                        out.push(')');
                        index = end;
                        continue;
                    }
                } else if matches!(
                    command,
                    "operatorname" | "mathrm" | "mathbf" | "mathit" | "text"
                ) {
                    // `\operatorname*{argmax}`: the star belongs to the command.
                    let starred = text[command_end..].starts_with('*');
                    let argument_start = command_end + usize::from(starred);
                    if let Some((name, end)) = braced_group_at(text, argument_start) {
                        push_normalized(out, name);
                        index = end;
                        continue;
                    }
                } else if matches!(
                    command,
                    "left" | "right" | "big" | "bigl" | "bigr" | "Big" | "Bigl" | "Bigr"
                ) {
                    index = command_end;
                    continue;
                } else if matches!(command, "quad" | "qquad") {
                    out.push(' ');
                    index = command_end;
                    continue;
                } else if matches!(command, "begin" | "end") {
                    if let Some((environment, end)) = braced_group_at(text, command_end) {
                        if environment == "cases" {
                            if command == "begin" {
                                out.push_str("{ ");
                            }
                            index = end;
                            continue;
                        }
                    }
                }
                // Malformed or unknown commands remain literal.
                out.push_str(&text[index..command_end]);
                index = command_end;
                continue;
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if matches!(ch, '_' | '^') {
            if let Some((script, end)) = script_at(text, index + ch.len_utf8(), ch == '_') {
                out.push_str(&script);
                index = end;
                continue;
            }
            if let Some((script, end)) = tex_argument_at(text, index + ch.len_utf8()) {
                out.push(ch);
                out.push('(');
                push_normalized(out, script);
                out.push(')');
                index = end;
                continue;
            }
        }
        out.push(ch);
        index += ch.len_utf8();
    }
}

/// The combining mark that stands for a TeX accent command.
fn accent_mark(command: &str) -> Option<char> {
    Some(match command {
        "bar" => '\u{0304}',
        "overline" => '\u{0305}',
        "hat" | "widehat" => '\u{0302}',
        "tilde" | "widetilde" => '\u{0303}',
        "dot" => '\u{0307}',
        "ddot" => '\u{0308}',
        _ => return None,
    })
}

/// Normalize `base` and put `mark` after each of its letters and digits.
fn push_accented(out: &mut String, base: &str, mark: char) {
    let mut shown = String::with_capacity(base.len());
    push_normalized(&mut shown, base);
    for ch in shown.chars() {
        out.push(ch);
        if ch.is_alphabetic() || ch.is_ascii_digit() {
            out.push(mark);
        }
    }
}

fn tex_argument_at(text: &str, start: usize) -> Option<(&str, usize)> {
    let whitespace = text[start..]
        .char_indices()
        .take_while(|(_, ch)| ch.is_whitespace())
        .map(|(_, ch)| ch.len_utf8())
        .sum::<usize>();
    let start = start + whitespace;
    if text[start..].starts_with('{') {
        return braced_group_at(text, start);
    }
    let ch = text[start..].chars().next()?;
    Some((&text[start..start + ch.len_utf8()], start + ch.len_utf8()))
}

fn braced_group_at(text: &str, start: usize) -> Option<(&str, usize)> {
    if !text[start..].starts_with('{') {
        return None;
    }
    let inner_start = start + 1;
    let mut depth = 1_usize;
    for (offset, ch) in text[inner_start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let end = inner_start + offset;
                    return Some((&text[inner_start..end], end + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn script_at(text: &str, start: usize, subscript: bool) -> Option<(String, usize)> {
    let rest = &text[start..];
    let (content, end) = if let Some(braced) = rest.strip_prefix('{') {
        let closing = braced.find('}')?;
        (&braced[..closing], start + closing + 2)
    } else {
        let ch = rest.chars().next()?;
        (&rest[..ch.len_utf8()], start + ch.len_utf8())
    };
    if content.is_empty() {
        return None;
    }
    let mut converted = String::with_capacity(content.len());
    for ch in content.chars() {
        converted.push(script_char(ch, subscript)?);
    }
    Some((converted, end))
}

fn script_char(ch: char, subscript: bool) -> Option<char> {
    let value = if subscript {
        match ch {
            '0' => '₀',
            '1' => '₁',
            '2' => '₂',
            '3' => '₃',
            '4' => '₄',
            '5' => '₅',
            '6' => '₆',
            '7' => '₇',
            '8' => '₈',
            '9' => '₉',
            '+' => '₊',
            '-' => '₋',
            '=' => '₌',
            '(' => '₍',
            ')' => '₎',
            'i' => 'ᵢ',
            'j' => 'ⱼ',
            'k' => 'ₖ',
            'l' => 'ₗ',
            'm' => 'ₘ',
            'n' => 'ₙ',
            'p' => 'ₚ',
            'r' => 'ᵣ',
            's' => 'ₛ',
            't' => 'ₜ',
            'x' => 'ₓ',
            _ => return None,
        }
    } else {
        match ch {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            '9' => '⁹',
            '+' => '⁺',
            '-' => '⁻',
            '=' => '⁼',
            '(' => '⁽',
            ')' => '⁾',
            'a' => 'ᵃ',
            'b' => 'ᵇ',
            'c' => 'ᶜ',
            'd' => 'ᵈ',
            'e' => 'ᵉ',
            'f' => 'ᶠ',
            'g' => 'ᵍ',
            'h' => 'ʰ',
            'i' => 'ⁱ',
            'j' => 'ʲ',
            'k' => 'ᵏ',
            'l' => 'ˡ',
            'm' => 'ᵐ',
            'n' => 'ⁿ',
            'o' => 'ᵒ',
            'p' => 'ᵖ',
            'r' => 'ʳ',
            's' => 'ˢ',
            't' => 'ᵗ',
            'u' => 'ᵘ',
            'v' => 'ᵛ',
            'w' => 'ʷ',
            'x' => 'ˣ',
            'y' => 'ʸ',
            'z' => 'ᶻ',
            _ => return None,
        }
    };
    Some(value)
}

fn named_symbol(command: &str) -> Option<&'static str> {
    Some(match command {
        "sum" => "∑",
        "prod" => "∏",
        "times" => "×",
        "cdot" => "·",
        "pm" => "±",
        "neq" => "≠",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "approx" => "≈",
        "equiv" => "≡",
        "infty" => "∞",
        "to" => "→",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "theta" => "θ",
        "lambda" => "λ",
        "mu" => "μ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "phi" => "φ",
        "omega" => "ω",
        "eta" => "η",
        "kappa" => "κ",
        "nu" => "ν",
        "xi" => "ξ",
        "chi" => "χ",
        "psi" => "ψ",
        "varepsilon" => "ε",
        "Delta" => "Δ",
        "Sigma" => "Σ",
        "Omega" => "Ω",
        "ne" => "≠",
        "in" => "∈",
        "notin" => "∉",
        "cup" => "∪",
        "cap" => "∩",
        "forall" => "∀",
        "exists" => "∃",
        "partial" => "∂",
        "nabla" => "∇",
        "int" => "∫",
        "rightarrow" => "→",
        "leftarrow" => "←",
        "Rightarrow" => "⇒",
        "Leftrightarrow" => "⇔",
        "ldots" | "dots" | "cdots" => "…",
        "mid" | "lvert" | "rvert" | "vert" => "|",
        // Operator names are upright words in TeX; here they are plain words.
        "det" => "det",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "log" => "log",
        "ln" => "ln",
        "exp" => "exp",
        "lim" => "lim",
        "max" => "max",
        "min" => "min",
        "gcd" => "gcd",
        "dim" => "dim",
        "ker" => "ker",
        "arg" => "arg",
        _ => return None,
    })
}
