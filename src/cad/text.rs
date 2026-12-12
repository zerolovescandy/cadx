/// Expand classic AutoCAD `%%` inline control codes into Unicode symbols.
///
/// Handles `%%c`/`%%C` (`Ø`), `%%d`/`%%D` (`°`), `%%p`/`%%P` (`±`), `%%%` (`%`),
/// `%%u`/`%%U`/`%%o`/`%%O` underline/overline toggles (stripped), and `%%NNN` numeric codes.
pub fn expand_cad_control_codes(raw: &str) -> String {
    if !raw.contains("%%") {
        return raw.to_string();
    }
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;

    while i < len {
        if i + 2 < len && chars[i] == '%' && chars[i + 1] == '%' {
            let code = chars[i + 2];
            match code {
                'c' | 'C' => {
                    out.push('Ø');
                    i += 3;
                    continue;
                }
                'd' | 'D' => {
                    out.push('°');
                    i += 3;
                    continue;
                }
                'p' | 'P' => {
                    out.push('±');
                    i += 3;
                    continue;
                }
                'u' | 'U' | 'o' | 'O' => {
                    i += 3;
                    continue;
                }
                '%' => {
                    out.push('%');
                    i += 3;
                    continue;
                }
                d0 if d0.is_ascii_digit()
                    && i + 4 < len
                    && chars[i + 3].is_ascii_digit()
                    && chars[i + 4].is_ascii_digit() =>
                {
                    let num_str: String = chars[i + 2..i + 5].iter().collect();
                    if let Ok(val) = num_str.parse::<u16>() {
                        if (32..=255).contains(&val) {
                            out.push(char::from(val as u8));
                            i += 5;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    out
}

/// Strip AutoCAD MTEXT inline formatting codes into readable plain text.
///
/// Handles `\P` (newline), `\~` (non-breaking space), escaped `\\`/`\{`/`\}`,
/// `\Snum^den;` stacked fractions, inline style codes (`\f`, `\H`, `\W`, `\Q`,
/// `\T`, `\C`, `\A`, `\p`, `\L`, `\l`, `\O`, `\o`, `\K`, `\k`), and grouping braces.
pub fn strip_mtext_formatting(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;

    while i < len {
        let ch = chars[i];
        if ch == '{' || ch == '}' {
            i += 1;
            continue;
        }
        if ch == '\\' && i + 1 < len {
            let next = chars[i + 1];
            match next {
                '\\' | '{' | '}' => {
                    out.push(next);
                    i += 2;
                    continue;
                }
                'P' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                '~' => {
                    out.push(' ');
                    i += 2;
                    continue;
                }
                'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {
                    i += 2;
                    continue;
                }
                'S' | 's' => {
                    // Stacked fraction: \Snum^den; or \Snum/den; or \Snum#den;
                    let mut j = i + 2;
                    while j < len && chars[j] != ';' {
                        j += 1;
                    }
                    let inner: String = chars[i + 2..j].iter().collect();
                    let formatted = inner.replace(['^', '#'], "/");
                    out.push_str(formatted.trim());
                    i = if j < len { j + 1 } else { len };
                    continue;
                }
                'f' | 'F' | 'H' | 'h' | 'W' | 'w' | 'Q' | 'q' | 'T' | 't' | 'C' | 'c' | 'A'
                | 'a' | 'p' | 'b' | 'B' => {
                    // Control sequence terminated by ';'
                    let mut j = i + 2;
                    while j < len && chars[j] != ';' {
                        j += 1;
                    }
                    if j < len {
                        i = j + 1;
                        continue;
                    }
                }
                'U' | 'u' if i + 6 < len && chars[i + 2] == '+' => {
                    // Unicode escape \U+XXXX
                    let hex: String = chars[i + 3..i + 7].iter().collect();
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(uc) = char::from_u32(code) {
                            out.push(uc);
                            i += 7;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(ch);
        i += 1;
    }

    expand_cad_control_codes(out.trim())
}

#[derive(Debug, Clone, PartialEq)]
pub struct StyledTextLine {
    pub text: String,
    pub bold: bool,
    pub height_scale: f64,
}

fn extract_inline_height_scale(raw_line: &str) -> f64 {
    let lower = raw_line.to_ascii_lowercase();
    let Some(pos) = lower.find("\\h") else {
        return 1.0;
    };
    let rest = &lower[pos + 2..];
    let Some(semi) = rest.find(';') else {
        return 1.0;
    };
    let token = rest[..semi].trim();
    if let Some(num_str) = token.strip_suffix('x') {
        if let Ok(v) = num_str.trim().parse::<f64>() {
            if v.is_finite() {
                return v.clamp(0.55, 1.60);
            }
        }
    }
    1.0
}

/// Split raw MTEXT content into clean per-line text with inline bold and `\H<factor>x;` height scale.
pub fn parse_mtext_styled_lines(raw: &str) -> Vec<StyledTextLine> {
    let chars: Vec<char> = raw.chars().collect();
    let mut raw_lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == 'P' {
                raw_lines.push(std::mem::take(&mut cur));
                i += 2;
                continue;
            } else if next == '\\' {
                cur.push('\\');
                cur.push('\\');
                i += 2;
                continue;
            }
        }
        if ch == '\n' {
            raw_lines.push(std::mem::take(&mut cur));
            i += 1;
            continue;
        }
        if ch != '\r' {
            cur.push(ch);
        }
        i += 1;
    }
    raw_lines.push(cur);

    let mut out = Vec::with_capacity(raw_lines.len());
    for rl in raw_lines {
        let clean = strip_mtext_formatting(&rl);
        if clean.is_empty() {
            continue;
        }
        let low = rl.to_ascii_lowercase();
        let bold = low.contains("\\b1") || low.contains("|b1");
        let height_scale = extract_inline_height_scale(&rl);
        out.push(StyledTextLine {
            text: clean,
            bold,
            height_scale,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_mtext_codes_cleanly() {
        let raw = r"{\fArial|b1;\H2.5;COZINHA\P12,50 m\U+00B2}";
        assert_eq!(strip_mtext_formatting(raw), "COZINHA\n12,50 m²");

        let frac = r"COTA {\H0.8;\S1^2;} POL";
        assert_eq!(strip_mtext_formatting(frac), "COTA 1/2 POL");

        let escaped = r"\{Bloco\\Teste\}\~OK";
        assert_eq!(strip_mtext_formatting(escaped), "{Bloco\\Teste} OK");
    }

    #[test]
    fn parses_styled_mtext_lines_with_bold_and_height_scale() {
        let raw = r"{\b1;SALA}\P{\H0.82x;A: 20,00 m²}";
        let lines = parse_mtext_styled_lines(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "SALA");
        assert!(lines[0].bold);
        assert!((lines[0].height_scale - 1.0).abs() < 1e-6);
        assert_eq!(lines[1].text, "A: 20,00 m²");
        assert!(!lines[1].bold);
        assert!((lines[1].height_scale - 0.82).abs() < 1e-6);
    }

    #[test]
    fn expands_classic_cad_control_codes() {
        assert_eq!(
            expand_cad_control_codes("%%c150mm 45%%d %%p0.5 %%uSUB%%o %%% %%176%%177%%216"),
            "Ø150mm 45° ±0.5 SUB % °±Ø"
        );
        assert_eq!(
            strip_mtext_formatting(r"{\fArial|b1;%%c200\P90%%d %%p2}"),
            "Ø200\n90° ±2"
        );
    }
}
