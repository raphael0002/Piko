//! Quick math for the Ask bar ("12*(3+4)=", "2^10", "15% * 80", "sqrt 2")
//! and currency queries ("100usd to idr="). Pure functions, no I/O.

/// Evaluate an arithmetic expression. Err for anything that isn't one.
pub fn eval(src: &str) -> Result<f64, ()> {
    let s: Vec<char> = src
        .chars()
        .map(|c| match c {
            '×' => '*',
            '÷' => '/',
            '−' => '-',
            c => c,
        })
        .collect();
    let mut p = P { s: &s, i: 0 };
    let v = p.expr()?;
    p.ws();
    if p.i != s.len() || !v.is_finite() {
        return Err(());
    }
    Ok(v)
}

/// True when the text looks like math worth previewing (has an operator or function, not just a number).
pub fn looks_like_math(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.chars().any(|c| "+-*/^%()×÷√".contains(c) || c.is_alphabetic()) && eval(t).is_ok() && t.parse::<f64>().is_err()
}

struct P<'a> {
    s: &'a [char],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: char) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expr(&mut self) -> Result<f64, ()> {
        let mut v = self.term()?;
        loop {
            if self.eat('+') {
                v += self.term()?;
            } else if self.eat('-') {
                v -= self.term()?;
            } else {
                return Ok(v);
            }
        }
    }
    fn term(&mut self) -> Result<f64, ()> {
        let mut v = self.power()?;
        loop {
            if self.eat('*') {
                v *= self.power()?;
            } else if self.eat('/') {
                let d = self.power()?;
                if d == 0.0 {
                    return Err(());
                }
                v /= d;
            } else {
                return Ok(v);
            }
        }
    }
    fn power(&mut self) -> Result<f64, ()> {
        let b = self.unary()?;
        if self.eat('^') {
            let e = self.power()?; // right-associative
            return Ok(b.powf(e));
        }
        Ok(b)
    }
    fn unary(&mut self) -> Result<f64, ()> {
        if self.eat('-') {
            return Ok(-self.unary()?);
        }
        if self.eat('+') {
            return self.unary();
        }
        let v = self.primary()?;
        // "15%" is 0.15
        if self.eat('%') {
            return Ok(v / 100.0);
        }
        Ok(v)
    }
    fn primary(&mut self) -> Result<f64, ()> {
        self.ws();
        if self.eat('(') {
            let v = self.expr()?;
            return if self.eat(')') { Ok(v) } else { Err(()) };
        }
        if self.eat('√') {
            return Ok(self.unary()?.sqrt());
        }
        let start = self.i;
        if self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
            while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == '.' || (*c == ',' && self.s.get(self.i + 1).is_some_and(|d| d.is_ascii_digit()))) {
                self.i += 1;
            }
            let n: String = self.s[start..self.i].iter().filter(|c| **c != ',').collect();
            return n.parse().map_err(|_| ());
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        let name: String = self.s[start..self.i].iter().collect::<String>().to_ascii_lowercase();
        match name.as_str() {
            "pi" => Ok(std::f64::consts::PI),
            "e" => Ok(std::f64::consts::E),
            "" => Err(()),
            f => {
                let x = self.unary()?;
                Ok(match f {
                    "sqrt" => x.sqrt(),
                    "sin" => x.to_radians().sin(),
                    "cos" => x.to_radians().cos(),
                    "tan" => x.to_radians().tan(),
                    "ln" => x.ln(),
                    "log" => x.log10(),
                    "abs" => x.abs(),
                    "round" => x.round(),
                    _ => return Err(()),
                })
            }
        }
    }
}

/// Human formatting: thousands separators, at most 10 significant digits, no trailing zeros.
pub fn fmt(v: f64) -> String {
    if v.abs() >= 1e15 || (v != 0.0 && v.abs() < 1e-6) {
        return format!("{v:.6e}");
    }
    let digits = (10 - (v.abs().max(1.0).log10().floor() as i32 + 1)).clamp(0, 9) as usize;
    let s = format!("{v:.digits$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    let (neg, s) = s.strip_prefix('-').map_or((false, s.as_str()), |r| (true, r));
    let (int, frac) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b)));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}{}{}", if neg && v != 0.0 { "-" } else { "" }, grouped, frac.map(|f| format!(".{f}")).unwrap_or_default())
}

/// "100usd to idr", "100 USD in EUR", "€5 to usd" → (amount, FROM, TO).
pub fn currency(q: &str) -> Option<(f64, String, String)> {
    let q = q.trim().trim_end_matches('=').trim().to_ascii_lowercase().replace('€', "eur ").replace('$', "usd ").replace('£', "gbp ").replace('¥', "jpy ");
    let words: Vec<&str> = q.split_whitespace().filter(|w| *w != "to" && *w != "in").collect();
    let joined = words.concat();
    if !joined.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == ',') {
        return None; // operators etc.: that's math, not money
    }
    // the number may come before or after the first code ("100usd", "eur 5")
    let num: String = joined.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    let amount: f64 = if num.is_empty() { 1.0 } else { num.parse().ok()? };
    let codes: String = joined.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    if codes.len() != 6 {
        return None;
    }
    Some((amount, codes[..3].to_ascii_uppercase(), codes[3..].to_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic() {
        assert_eq!(eval("12*(3+4)"), Ok(84.0));
        assert_eq!(eval("2^3^2"), Ok(512.0)); // right-associative
        assert_eq!(eval("-3 + 5"), Ok(2.0));
        assert_eq!(eval("15% * 80"), Ok(12.0));
        assert_eq!(eval("1,250 / 5"), Ok(250.0));
        assert_eq!(eval("10 ÷ 4 × 2"), Ok(5.0));
        assert!((eval("sqrt 2").unwrap() - std::f64::consts::SQRT_2).abs() < 1e-12);
        assert!((eval("sin 30").unwrap() - 0.5).abs() < 1e-12);
        assert_eq!(eval("1/0"), Err(()));
        assert_eq!(eval("hello"), Err(()));
        assert_eq!(eval("(1+2"), Err(()));
        assert_eq!(eval(""), Err(()));
    }

    #[test]
    fn preview_only_for_real_math() {
        assert!(looks_like_math("3+4"));
        assert!(!looks_like_math("42"));
        assert!(!looks_like_math("what is the weather"));
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt(84.0), "84");
        assert_eq!(fmt(1234567.0), "1,234,567");
        assert_eq!(fmt(0.1 + 0.2), "0.3");
        assert_eq!(fmt(-2.5), "-2.5");
        assert_eq!(fmt(1.0 / 3.0), "0.333333333");
    }

    #[test]
    fn currency_queries() {
        assert_eq!(currency("100usd to idr="), Some((100.0, "USD".into(), "IDR".into())));
        assert_eq!(currency("100 USD in EUR"), Some((100.0, "USD".into(), "EUR".into())));
        assert_eq!(currency("2,500 jpy to gbp="), Some((2500.0, "JPY".into(), "GBP".into())));
        assert_eq!(currency("€5 to usd"), Some((5.0, "EUR".into(), "USD".into())));
        assert_eq!(currency("12*4"), None);
        assert_eq!(currency("100 dollars to rupiah"), None);
    }
}
