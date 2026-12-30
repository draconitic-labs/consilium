//! Bounded exact arithmetic for local tool calls. No floating-point fallback.
type Calc<T> = Result<T, &'static str>;
const OVERFLOW: &str = "Integer overflow. Reduce the numbers or split the calculation.";
const FIELDS: &str = "Use one to six arithmetic expressions separated by commas or newlines.";

fn bounded(input: &str) -> Calc<&str> {
    if input.len() > 320 {
        return Err("Use at most 320 bytes of arithmetic.");
    }
    Ok(input.trim())
}

pub(super) fn calculate(input: &str) -> Result<String, String> {
    let raw = bounded(input)?;
    // Some models put a single literal pair of brackets around the list
    // inside the declared string. Only strip that wrapper. Every field
    // still goes through the same bounded grammar, without JSON floats.
    let fields: Vec<String> = if raw.starts_with('[') && raw.contains('"') {
        serde_json::from_str(raw).map_err(|_| FIELDS)?
    } else {
        let raw = raw
            .strip_prefix('[')
            .and_then(|list| list.strip_suffix(']'))
            .unwrap_or(raw);
        raw.split([',', '\n']).map(str::to_owned).collect()
    };
    if !(1..=6).contains(&fields.len()) {
        return Err(FIELDS.into());
    }
    let mut output = Vec::new();
    for field in fields {
        let source = field.trim().replace('−', "-");
        let Audit {
            numerator: n,
            denominator: d,
            ..
        } = audit(&source)?;
        let suffix = if d == 1 {
            String::new()
        } else {
            format!("/{d}")
        };
        output.push(format!("{source} = {n}{suffix}"));
    }
    Ok(output.join("\n"))
}

pub(super) struct Audit {
    pub numerator: i128,
    pub denominator: i128,
    pub expression: Option<String>,
}

/// One expression. The optional Lean term contains only rendered integers and
/// fixed tokens. Roots and powers are evaluated but have no Lean translation.
pub(super) fn audit(input: &str) -> Result<Audit, String> {
    let source = bounded(input)?.replace('−', "-");
    if source.is_empty() {
        return Err(FIELDS.into());
    }
    if !source.replace("sqrt", "").bytes().all(|b| {
        matches!(
            b,
            b'0'..=b'9' | b'+' | b'-' | b'*' | b'/' | b'^' | b'.' | b'(' | b')' | b' ' | b'\t'
        )
    }) {
        return Err("Use numbers and sqrt only. Remove variables and units first.".into());
    }
    let mut parser = Parser {
        rest: &source,
        remaining: 96,
    };
    let (Ratio(numerator, denominator), expression) = parser.expression(0, 0)?;
    if !parser.rest.trim().is_empty() {
        return Err("Unexpected input. Use explicit * for multiplication.".into());
    }
    if expression.as_deref().is_some_and(|s| !allowed(s)) {
        return Err("Unsupported arithmetic translation.".into());
    }
    Ok(Audit {
        numerator,
        denominator,
        expression,
    })
}

// Independently check the generated token vocabulary. A digit sequence must
// be a typed literal. No comments, extra identifiers, or line breaks.
fn allowed(mut text: &str) -> bool {
    while !text.is_empty() {
        let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
        let next = if rest.len() != text.len() {
            rest.strip_prefix(" : Rat)")
        } else {
            ["(-", "(", ")", " + ", " - ", " * ", " / "]
                .iter()
                .find_map(|token| text.strip_prefix(token))
        };
        let Some(rest) = next else { return false };
        text = rest;
    }
    true
}

// Reduced form with positive denominator. Exclude i128::MIN so negation and
// absolute value are always representable, including on intermediate results.
struct Ratio(i128, i128);

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl Ratio {
    fn new(n: i128, d: i128) -> Calc<Self> {
        if d == 0 {
            return Err("Division by zero.");
        }
        let a = n.checked_abs().ok_or(OVERFLOW)?;
        let b = d.checked_abs().ok_or(OVERFLOW)?;
        let g = gcd(a, b);
        Ok(Self(if d < 0 { -n / g } else { n / g }, b / g))
    }

    fn sqrt(self) -> Calc<Self> {
        if self.0 < 0 {
            return Err("Negative square root.");
        }
        let (n, d) = (self.0.isqrt(), self.1.isqrt());
        if n * n != self.0 || d * d != self.1 {
            return Err("Square root is irrational. Only exact rational roots are supported.");
        }
        Ok(Self(n, d))
    }

    fn apply(self, op: char, rhs: Self) -> Calc<Self> {
        let Self(a, b) = self;
        let Self(c, d) = rhs;
        match op {
            '+' | '-' => {
                let g = gcd(b, d);
                let l = a.checked_mul(d / g).ok_or(OVERFLOW)?;
                let r = c.checked_mul(b / g).ok_or(OVERFLOW)?;
                let n = if op == '+' {
                    l.checked_add(r)
                } else {
                    l.checked_sub(r)
                };
                Self::new(n.ok_or(OVERFLOW)?, b.checked_mul(d / g).ok_or(OVERFLOW)?)
            }
            '*' | '/' => {
                let (c, d) = if op == '/' { (d, c) } else { (c, d) };
                if d == 0 {
                    return Err("Division by zero.");
                }
                // Cancel before multiplying so large reciprocal factors can fit.
                let (x, y) = (gcd(a.abs(), d.abs()), gcd(b, c.abs()));
                Self::new(
                    (a / x).checked_mul(c / y).ok_or(OVERFLOW)?,
                    (b / y).checked_mul(d / x).ok_or(OVERFLOW)?,
                )
            }
            '^' => {
                if d != 1 || !(-32..=32).contains(&c) {
                    return Err("Use an integer exponent from -32 to 32.");
                }
                if a == 0 && c == 0 {
                    return Err("Undefined zero power.");
                }
                let (n, d) = if c < 0 { (b, a) } else { (a, b) };
                let p = c.unsigned_abs() as u32;
                Self::new(
                    n.checked_pow(p).ok_or(OVERFLOW)?,
                    d.checked_pow(p).ok_or(OVERFLOW)?,
                )
            }
            _ => Err("Unexpected operator."),
        }
    }
}

struct Parser<'a> {
    rest: &'a str,
    remaining: u8,
}

type Term = (Ratio, Option<String>);

impl<'a> Parser<'a> {
    fn take(&mut self, token: &str) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn digits(&mut self) -> &'a str {
        let input = self.rest;
        self.rest = input.trim_start_matches(|c: char| c.is_ascii_digit());
        &input[..input.len() - self.rest.len()]
    }

    fn number(&mut self) -> Calc<Term> {
        let whole = self.digits();
        let fraction = if let Some(rest) = self.rest.strip_prefix('.') {
            self.rest = rest;
            self.digits()
        } else {
            ""
        };
        if whole.is_empty() && fraction.is_empty() {
            return Err("Expected a number or a parenthesis.");
        }
        let fraction = fraction.trim_end_matches('0');
        let n = format!("0{whole}{fraction}")
            .parse()
            .map_err(|_| OVERFLOW)?;
        let d = 10i128.checked_pow(fraction.len() as u32).ok_or(OVERFLOW)?;
        let value = Ratio::new(n, d)?;
        let term = if d == 1 {
            format!("({n} : Rat)")
        } else {
            format!("(({n} : Rat) / ({d} : Rat))")
        };
        Ok((value, Some(term)))
    }

    fn expression(&mut self, minimum: u8, depth: u8) -> Calc<Term> {
        if depth > 32 || self.remaining == 0 {
            return Err("Expression too complex. Split it into smaller calculations.");
        }
        self.remaining -= 1;
        let (mut value, mut term) = if self.take("-") {
            let (Ratio(n, d), term) = self.expression(3, depth + 1)?;
            (Ratio(-n, d), term.map(|s| format!("(-{s})")))
        } else if self.take("+") {
            self.expression(3, depth + 1)?
        } else {
            let root = self.take("sqrt");
            if self.take("(") {
                let inner = self.expression(0, depth + 1)?;
                if !self.take(")") {
                    return Err("Missing closing parenthesis.");
                }
                if root {
                    (inner.0.sqrt()?, None)
                } else {
                    inner
                }
            } else if root {
                return Err("Use sqrt(number).");
            } else {
                self.number()?
            }
        };
        loop {
            let text = self.rest.trim_start();
            let (op, size) = if text.starts_with("**") {
                ('^', 2)
            } else {
                (text.chars().next().unwrap_or(' '), 1)
            };
            let rank = match op {
                '+' | '-' => 1,
                '*' | '/' => 2,
                '^' => 3,
                _ => break,
            };
            if rank < minimum {
                break;
            }
            self.rest = &text[size..];
            // Only exponentiation associates right. It also binds before unary minus.
            let (rhs, right) =
                self.expression(if op == '^' { rank } else { rank + 1 }, depth + 1)?;
            value = value.apply(op, rhs)?;
            term = if op == '^' {
                None
            } else {
                term.zip(right).map(|(l, r)| format!("({l} {op} {r})"))
            };
        }
        Ok((value, term))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_signs_and_exact_fractions() {
        assert_eq!(
            calculate(" −2^2, (-2)**2, 2^-3, 2^3^2\n8/4/2, 3--2 ").unwrap(),
            "-2^2 = -4\n(-2)**2 = 4\n2^-3 = 1/8\n2^3^2 = 512\n8/4/2 = 1\n3--2 = 5"
        );
        assert_eq!(
            calculate(r#"[".1 + 0.20","sqrt(4/9)","2./-.5","sqrt(0)"]"#).unwrap(),
            ".1 + 0.20 = 3/10\nsqrt(4/9) = 2/3\n2./-.5 = -4\nsqrt(0) = 0"
        );
        assert_eq!(calculate("1+2*3-8/(1+3)").unwrap(), "1+2*3-8/(1+3) = 5");
        assert_eq!(calculate("(-2)^-3").unwrap(), "(-2)^-3 = -1/8");
        assert_eq!(
            calculate("[.7-0.6, (4+5)/2]").unwrap(),
            ".7-0.6 = 1/10\n(4+5)/2 = 9/2"
        );
        assert_eq!(calculate("[1]").unwrap(), "1 = 1");
    }

    #[test]
    fn overflow_and_cancellation() {
        let max = i128::MAX;
        for input in [
            format!("{max}+1"),
            format!("-{max}-1"),
            format!("{max}^2"),
            format!("1/{max}/2"),
            "100^32".into(),
            "9".repeat(80),
        ] {
            assert_eq!(calculate(&input).unwrap_err(), OVERFLOW);
        }
        let q = audit(&format!("(2/{max})*({max}/3)")).unwrap();
        assert_eq!((q.numerator, q.denominator), (2, 3));
        let q = audit(&format!("1/{max} + 2/{max}")).unwrap();
        assert_eq!((q.numerator, q.denominator), (3, max));
        assert_eq!(audit("2^32").unwrap().numerator, 1 << 32);
        assert_eq!(audit("2^-32").unwrap().denominator, 1 << 32);
    }

    #[test]
    fn invalid_values_and_resource_limits() {
        for input in [
            "",
            "2,",
            "2,,3",
            "1,2,3,4,5,6,7",
            "[]",
            "[1,]",
            "[1",
            "1]",
            "[1,2+f()]",
            "[[1,2],3]",
            "[1,2,3,4,5,6,7]",
            "[[1]]",
            r#"["1", null]"#,
            ".",
            "2..5",
            "2 .3",
            "2(4)",
            "(2",
            "2)",
            "()",
            "+",
            "1e3",
            "2 3",
            "1 / 0",
            "0/0",
            "0**0",
            "0^-1",
            "sqrt(-1)",
            "sqrt(2)",
            "sqrt(1/2)",
            "sqrt 9",
            "1^33",
            "2^-33",
            "2^(1/2)",
            "2***3",
            "3,1/0",
        ] {
            assert!(calculate(input).is_err(), "accepted {input:?}");
        }
        assert!(calculate(&format!("{}1", " ".repeat(319))).is_ok());
        assert!(calculate(&format!("{}1", " ".repeat(320))).is_err());
        for input in [
            format!("{}1{}", "(".repeat(40), ")".repeat(40)),
            format!("{}1", "-".repeat(40)),
            format!("{}1", "1^".repeat(40)),
            format!("{}1", "1+".repeat(96)),
        ] {
            assert!(calculate(&input).unwrap_err().contains("too complex"));
        }
    }

    #[test]
    fn audit_rebuilds_only_typed_rational_terms() {
        let q = audit(" −(.80 + 2) * 03/4 ").unwrap();
        assert_eq!((q.numerator, q.denominator), (-21, 10));
        assert_eq!(
            q.expression.unwrap(),
            "(((-(((8 : Rat) / (10 : Rat)) + (2 : Rat))) * (3 : Rat)) / (4 : Rat))"
        );
        assert_eq!(
            audit("1--2").unwrap().expression.unwrap(),
            "((1 : Rat) - (-(2 : Rat)))"
        );
        for input in ["sqrt(4)", "3+2^3", "-(2**2)/3", "1 + sqrt(4/9)"] {
            assert!(audit(input).unwrap().expression.is_none());
        }
        for input in [
            "1 / 0",
            "1/(2-2)",
            "1,2",
            "1\n2",
            r#"["1"]"#,
            "1 : Rat",
            "(1 : Nat)",
            "1 -- hi",
            "1 /-2-/",
            "#eval 2",
            "0\nimport Init",
            "by decide",
            "1;2",
            "2\0",
            "1\u{202e}2",
            "１+２",
            "1//4",
            "sqrt(4);0",
        ] {
            assert!(audit(input).is_err(), "translated {input:?}");
        }
        for token in [
            "2",
            "(2 : Nat)",
            "(1 : Rat) --",
            "#eval",
            "1\n",
            "/-",
            "-/",
            "^",
        ] {
            assert!(!allowed(token));
        }
    }
}
