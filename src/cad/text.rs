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
                | 'a' | 'p' => {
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

    out.trim().to_string()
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
}
