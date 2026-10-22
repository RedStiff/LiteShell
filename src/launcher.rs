//! Start search as a launcher (Seelen-style, native): ranked fuzzy matching, the wrong
//! keyboard layout, and a calculator. All in-process, nothing indexed in the background.

/// How well `name` matches `query`; `None` = not at all, higher = better. Case-insensitive.
/// Prefix > word start > substring > initials («vsc» → Visual Studio Code) > the letters in
/// order. A query typed in the other layout (`ghjdslybr` for «провідник», `руддщ` for
/// «hello») matches too, a little lower.
pub fn score(name: &str, query: &str) -> Option<u32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(1);
    }
    let n = name.to_lowercase();
    let direct = score_lower(&n, &q);
    let swapped = swap_layout(&q).and_then(|alt| score_lower(&n, &alt)).map(|s| s.saturating_sub(5));
    direct.max(swapped)
}

fn score_lower(name: &str, q: &str) -> Option<u32> {
    if name == q {
        return Some(1000);
    }
    if name.starts_with(q) {
        return Some(900 - name.chars().count().min(200) as u32);
    }
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| w.starts_with(q)) {
        return Some(700);
    }
    if name.contains(q) {
        return Some(500);
    }
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if q.chars().count() >= 2 && initials.starts_with(q) {
        return Some(400);
    }
    // The letters in order from a word start, within a short span: «vstd» → Visual STuDio.
    // A looser match only adds noise (any long name holds most letters somewhere).
    let q_chars: Vec<char> = q.chars().filter(|c| !c.is_whitespace()).collect();
    if q_chars.len() < 3 {
        return None;
    }
    let n_chars: Vec<char> = name.chars().collect();
    let max_span = q_chars.len() * 3;
    let mut best: Option<usize> = None;
    for start in 0..n_chars.len() {
        let word_start = start == 0 || !n_chars[start - 1].is_alphanumeric();
        if !word_start || n_chars[start] != q_chars[0] {
            continue;
        }
        let mut at = start;
        let mut ok = true;
        for &qc in &q_chars[1..] {
            match n_chars[at + 1..].iter().position(|&c| c == qc) {
                Some(off) => at += 1 + off,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        let span = at + 1 - start;
        if ok && span <= max_span {
            best = Some(best.map_or(span, |b: usize| b.min(span)));
        }
    }
    best.map(|span| 300u32.saturating_sub(((span - q_chars.len()) as u32) * 20).max(100))
}

/// The same keys in the other layout: Latin (US QWERTY) ↔ Ukrainian (ЙЦУКЕН). `None` when
/// the query mixes both or has neither.
fn swap_layout(q: &str) -> Option<String> {
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,./`";
    const UK: &str = "йцукенгшщзхїфівапролджєячсмитьбю.'";
    let en: Vec<char> = EN.chars().collect();
    let uk: Vec<char> = UK.chars().collect();
    let latin = q.chars().any(|c| c.is_ascii_alphabetic());
    let cyrillic = q.chars().any(|c| ('\u{400}'..='\u{4FF}').contains(&c));
    if latin == cyrillic {
        return None;
    }
    let (from, to) = if latin { (&en, &uk) } else { (&uk, &en) };
    Some(
        q.chars()
            .map(|c| from.iter().position(|&f| f == c).map_or(c, |i| to[i]))
            .collect(),
    )
}

/// `=2+2*3`, or a plain expression with an operator (`12/4`, `2^10`, `(1,5+2)*3`): the
/// result, ready to show and copy. `None` for anything else (a name, a lone number).
pub fn calc(query: &str) -> Option<String> {
    let q = query.trim();
    let (expr, forced) = match q.strip_prefix('=') {
        Some(rest) => (rest.trim(), true),
        None => (q, false),
    };
    if expr.is_empty() || !expr.chars().all(|c| c.is_ascii_digit() || "+-*/%^()., ".contains(c)) {
        return None;
    }
    let has_op = expr.chars().skip(1).any(|c| "+-*/%^".contains(c));
    if !forced && !has_op {
        return None;
    }
    let tokens: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut parser = Parser { s: &tokens, i: 0 };
    let value = parser.expr()?;
    if parser.i != tokens.len() || !value.is_finite() {
        return None;
    }
    Some(format_number(value))
}

fn format_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let text = format!("{v:.10}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Recursive descent: `expr = term (+|- term)*`, `term = power (*|/|% power)*`,
/// `power = unary (^ power)?`, `unary = -unary | atom`, `atom = number | ( expr )`.
struct Parser<'a> {
    s: &'a [char],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(op @ ('+' | '-')) = self.peek() {
            self.i += 1;
            let rhs = self.term()?;
            v = if op == '+' { v + rhs } else { v - rhs };
        }
        Some(v)
    }

    fn term(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        while let Some(op @ ('*' | '/' | '%')) = self.peek() {
            self.i += 1;
            let rhs = self.power()?;
            v = match op {
                '*' => v * rhs,
                '/' => v / rhs,
                _ => v % rhs,
            };
        }
        Some(v)
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.peek() == Some('^') {
            self.i += 1;
            return Some(base.powf(self.power()?));
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<f64> {
        if self.peek() == Some('-') {
            self.i += 1;
            return Some(-self.unary()?);
        }
        self.atom()
    }

    fn atom(&mut self) -> Option<f64> {
        if self.peek() == Some('(') {
            self.i += 1;
            let v = self.expr()?;
            if self.peek() != Some(')') {
                return None;
            }
            self.i += 1;
            return Some(v);
        }
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',') {
            self.i += 1;
        }
        let number: String = self.s[start..self.i]
            .iter()
            .map(|&c| if c == ',' { '.' } else { c })
            .collect();
        number.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_prefers_prefix_then_words_then_fuzzy() {
        let prefix = score("Visual Studio Code", "vis").unwrap();
        let word = score("Visual Studio Code", "stu").unwrap();
        let inside = score("Visual Studio Code", "sual").unwrap();
        let initials = score("Visual Studio Code", "vsc").unwrap();
        let fuzzy = score("Visual Studio Code", "vstd").unwrap();
        assert!(prefix > word && word > inside && inside > initials && initials > fuzzy);
        assert_eq!(score("Notepad", "excel"), None);
        // Letters scattered over a long name are no match.
        assert_eq!(score("Microsoft Edge WebView2 Runtime", "провідник"), None);
        assert_eq!(score("Microsoft Visual Studio Installer", "mvs"), Some(400));
        assert_eq!(score("Notepad", ""), Some(1));
        assert!(score("Калькулятор", "  КАЛЬК ").is_some());
    }

    #[test]
    fn the_other_layout_finds_it() {
        assert!(score("Провідник", "ghjdslybr").is_some());
        assert!(score("Chrome", "срщ").is_some());
        assert!(score("Chrome", "chr").unwrap() > score("Chrome", "срк").unwrap());
    }

    #[test]
    fn calculator() {
        assert_eq!(calc("=2+2*3").as_deref(), Some("8"));
        assert_eq!(calc("(1,5+2)*3").as_deref(), Some("10.5"));
        assert_eq!(calc("2^10").as_deref(), Some("1024"));
        assert_eq!(calc("10/4").as_deref(), Some("2.5"));
        assert_eq!(calc("-3+1").as_deref(), Some("-2"));
        assert_eq!(calc("=42").as_deref(), Some("42"));
        assert_eq!(calc("42"), None);
        assert_eq!(calc("chrome"), None);
        assert_eq!(calc("1/0"), None);
        assert_eq!(calc("2+"), None);
    }
}
