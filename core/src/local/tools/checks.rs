//! Independent checks of closed arithmetic and supported real differential equations.
use super::arithmetic::audit;
use crate::child_io::ManagedChild;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

struct Claim {
    display: String,
    proposition: Option<String>,
    mismatch: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ArithmeticCheck {
    pub text: String,
    pub mismatch: bool,
}

fn bare_number(text: &str) -> bool {
    let s = text.strip_prefix(['+', '-', '−']).unwrap_or(text);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if let Some((n, d)) = s.split_once('/') {
        digits(n.trim_end()) && digits(d.trim_start())
    } else {
        digits(s)
            || s.split_once('.')
                .is_some_and(|(a, b)| (a.is_empty() || digits(a)) && digits(b))
    }
}

fn arithmetic(s: &str) -> Option<String> {
    if numbered(s.trim()) {
        return None;
    }
    let s = s
        .trim()
        .replace('−', "-")
        .replace('×', "*")
        .replace('÷', "/");
    // Avoid interpreting a calendar date or month as a subtraction or quotient.
    let flat = s.split_whitespace().collect::<String>();
    for separator in ['-', '/'] {
        for part in flat.split(|c: char| c != separator && !c.is_ascii_digit()) {
            let mut fields = part.trim_start_matches(separator).split(separator);
            let (Some(a), Some(b)) = (fields.next(), fields.next()) else {
                continue;
            };
            if b.is_empty() || b.len() > 2 {
                continue;
            }
            let date = match fields.next() {
                Some(c) => {
                    (a.len() == 4 && c.len() <= 2) || (a.len() <= 2 && matches!(c.len(), 2 | 4))
                }
                None => a.parse::<u16>().is_ok_and(|n| (1900..=2200).contains(&n)),
            };
            if date {
                return None;
            }
        }
    }
    Some(s)
}

fn claim(lhs: &str, rhs: &str) -> Option<Claim> {
    let lhs = arithmetic(lhs)?;
    let rhs = arithmetic(rhs)?;
    let left = audit(&lhs).ok()?;
    let right = audit(&rhs).ok()?;
    let (n, d) = (left.numerator, left.denominator);
    let matched = (n, d) == (right.numerator, right.denominator);
    let display = if matched {
        format!("{lhs} = {rhs}")
    } else {
        let value = if d == 1 {
            n.to_string()
        } else {
            format!("{n}/{d}")
        };
        format!("Mismatch · {lhs} ≠ {rhs} (left side = {value})")
    };
    // Only rebuilt typed terms and checked integers enter the Lean program.
    let proposition = left.expression.zip(right.expression).map(|(a, b)| {
        if matched {
            format!("{a} = {b}")
        } else {
            format!("({a} ≠ {b}) ∧ ({a} = (({n} : Rat) / ({d} : Rat)))")
        }
    });
    Some(Claim {
        display,
        proposition,
        mismatch: !matched,
    })
}

fn numbered(s: &str) -> bool {
    // A numbered Markdown item is not the first operand.
    let after_number = s.trim_start_matches(|c: char| c.is_ascii_digit());
    after_number.len() != s.len()
        && after_number
            .strip_prefix('.')
            .is_some_and(|t| t.starts_with(char::is_whitespace))
}

// Recognize a point and a function application, optionally scaled by a power.
// Keep spaces confined to this form so prose cannot become a label.
fn evaluation_label(mut label: &str) -> bool {
    let variable = |s: &str| s.starts_with(char::is_alphabetic) && s.chars().count() == 1;
    let point = |s: &str| !s.contains('/') && bare_number(s);
    if let Some((prefix, rest)) = label.split_once(':') {
        let Some((name, value)) = prefix.strip_prefix("At ").and_then(|s| s.split_once('=')) else {
            return false;
        };
        if !variable(name.trim()) || !point(value.trim()) {
            return false;
        }
        label = rest.trim();
    }
    if let Some((factor, rest)) = label.split_once(' ') {
        let Some((base, power)) = factor.split_once('^') else {
            return false;
        };
        if !variable(base) || power.parse::<i32>().is_err() {
            return false;
        }
        label = rest.trim_start();
    }
    label
        .strip_suffix(')')
        .and_then(|s| s.split_once('('))
        .is_some_and(|(name, arg)| variable(name.trim_end_matches(['\'', '′'])) && point(arg))
}

/// In "f(1) = 8 - 10 = -2" only the final, completely numerical
/// equality can be checked. Never include the label in a proof or notice.
fn equation(s: &str, allow_evaluation: bool) -> Option<Claim> {
    let s = s.trim();
    let s = s.strip_suffix('.').unwrap_or(s);
    let (left, value) = s.rsplit_once('=')?;
    if let Some((label, expression)) = left.rsplit_once('=') {
        let label = label.trim();
        if label.len() > 80 || !bare_number(value.trim()) {
            return None;
        }
        let compact = label.starts_with(char::is_alphabetic)
            && label
                .chars()
                .all(|c| c.is_alphanumeric() || "_'′(){}[]^".contains(c));
        if compact || allow_evaluation && evaluation_label(label) {
            return claim(expression, value);
        }
        return None;
    }
    claim(left, value)
}

fn claims(question: &str, answer: &str) -> Vec<Claim> {
    let mut found = Vec::new();
    let indented = |s: &str| s.starts_with("    ") || s.trim_start_matches(' ').starts_with('\t');
    if bare_number(answer.trim()) && !indented(answer) && !indented(question) {
        let lhs = question.trim();
        let lhs = lhs.strip_suffix('?').unwrap_or(lhs).trim_end();
        if !lhs.starts_with("- ")
            && !lhs.starts_with("+ ")
            && (lhs.contains("sqrt")
                || lhs
                    .trim_start_matches(['+', '-', '−'])
                    .contains(['+', '-', '−', '*', '/', '×', '÷', '^']))
        {
            found.extend(claim(lhs, answer.trim()));
        }
        return found;
    }
    let mut fence = None;
    for line in answer.lines() {
        let s = line.trim();
        if let Some(marker @ ('`' | '~')) = s.chars().next() {
            let width = s.chars().take_while(|&c| c == marker).count();
            if width >= 3 {
                match fence {
                    None => fence = Some((marker, width)),
                    Some((c, n)) if marker == c && width >= n && s.len() == width => fence = None,
                    _ => {}
                }
                continue;
            }
        }
        if fence.is_some() || indented(line) || s.starts_with("- ") || s.starts_with("+ ") {
            continue;
        }
        if s.contains(['\x60', '#']) || s.ends_with(';') {
            continue;
        }
        let mut allow_evaluation = true;
        for part in s.split(';') {
            let Some(item) = equation(part, allow_evaluation) else {
                // A preceding clause can be a condition on the whole evaluation.
                allow_evaluation = false;
                continue;
            };
            if !found.iter().any(|v| v.display == item.display) {
                found.push(item);
                if found.len() == 3 {
                    return found;
                }
            }
        }
    }
    found
}

fn executable() -> Option<PathBuf> {
    let path = match std::env::var_os("CONSILIUM_LOCAL_LEAN") {
        Some(value) => PathBuf::from(value),
        None => PathBuf::from(std::env::var_os("HOME")?)
            .join(".local/share/consilium/lean-4.19.0-linux/bin/lean"),
    };
    // Relative overrides (including "0") disable Lean. Never search PATH.
    path.is_absolute().then_some(path)
}

fn expected(output: &[u8], count: usize) -> bool {
    let Ok(text) = std::str::from_utf8(output) else {
        return false;
    };
    let mut lines = text.lines();
    count > 0
        && (0..count).all(|i| {
            let Some(line) = lines.next() else {
                return false;
            };
            line == format!("'checked{i}' depends on axioms: [propext]")
                || line == format!("'checked{i}' does not depend on any axioms")
        })
        && lines.next().is_none()
}

async fn bounded(reader: impl AsyncRead + Unpin, limit: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    if reader.take(limit + 1).read_to_end(&mut out).await? as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(out)
}

async fn output(
    mut cmd: Command,
    source: &str,
    seconds: u64,
    cancel: &CancellationToken,
) -> Option<Vec<u8>> {
    cmd.env_clear()
        .env("LANG", "C.UTF-8")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // macOS refuses this limit.
    #[cfg(target_os = "linux")]
    // SAFETY: the child sets its address-space limit without allocating or taking locks.
    unsafe {
        cmd.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: 2 << 30,
                rlim_max: 2 << 30,
            };
            if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    if cancel.is_cancelled() {
        return None;
    }
    let Ok(mut child) = ManagedChild::spawn(&mut cmd) else {
        return None;
    };
    let attempt = async {
        let mut input = child.take_stdin().ok_or(io::ErrorKind::BrokenPipe)?;
        let out = child.take_stdout().ok_or(io::ErrorKind::BrokenPipe)?;
        let err = child.take_stderr().ok_or(io::ErrorKind::BrokenPipe)?;
        let (_, stdout, _) = tokio::try_join!(
            async move { input.write_all(source.as_bytes()).await },
            bounded(out, 1024),
            bounded(err, 0)
        )?;
        let status = child.wait().await?;
        Ok::<_, io::Error>(status.success().then_some(stdout))
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        _ = tokio::time::sleep(Duration::from_secs(seconds)) => None,
        result = attempt => result.ok(),
    };
    if result.is_none() {
        child.terminate().await;
    }
    result.flatten()
}

async fn run(cmd: Command, source: &str, count: usize, cancel: &CancellationToken) -> bool {
    output(cmd, source, 2, cancel)
        .await
        .is_some_and(|out| expected(&out, count))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MathStatus {
    Verified,
    Mismatch,
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MathCheck {
    pub status: MathStatus,
    pub detail: String,
    /// Only populated after a successful, independently checked replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
}

pub const MATH_LIMIT: usize = 32 * 1024;

pub(crate) fn math_cue(question: &str, answer: &str) -> bool {
    answer.contains('=')
        && [answer, question].iter().any(|s| {
            [
                r"\prime",
                r"\frac{dy}",
                r"\frac{d^2y}",
                "differential equation",
            ]
            .iter()
            .any(|cue| s.contains(cue))
                || ["y'", "y′", "y″", "f'", "f′", "f″"].iter().any(|cue| {
                    s.match_indices(cue)
                        .any(|(i, _)| !s[..i].ends_with(char::is_alphabetic))
                })
        })
}

/// The folder holding SymPy, for people who have set one up.
pub(crate) fn sympy() -> Option<PathBuf> {
    let deps = std::env::var_os("CONSILIUM_SYMBOLIC_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| super::home().join(".local/share/consilium/symbolic"));
    (deps.is_absolute() && deps.join("sympy/__init__.py").is_file()).then_some(deps)
}

pub(crate) async fn symbolic(
    question: &str,
    answer: &str,
    original: Option<&str>,
    cancel: &CancellationToken,
) -> MathCheck {
    let unchecked = |detail: &str| MathCheck {
        status: MathStatus::Unchecked,
        detail: detail.into(),
        original: None,
    };
    if question.len().saturating_add(answer.len()) > MATH_LIMIT {
        return unchecked("This exchange exceeds the symbolic check limit.");
    }
    let Some(deps) = sympy() else {
        return unchecked("The local SymPy installation is unavailable.");
    };
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.args(["-I", "-B", "-S", "-c", include_str!("symbolic.py")])
        .arg(deps);
    let input = serde_json::json!([question, answer, original]).to_string();
    output(cmd, &input, 6, cancel)
        .await
        .and_then(|out| serde_json::from_slice::<MathCheck>(&out).ok())
        .unwrap_or_else(|| unchecked("The local symbolic checker did not finish."))
}

async fn prove(items: &[Claim], cancel: &CancellationToken) -> bool {
    let Some(path) = executable() else {
        return false;
    };
    let mut source = String::from(
        "import Std.Internal.Rat\nabbrev Rat := Std.Internal.Rat\nset_option maxHeartbeats 100000\n",
    );
    let mut count = 0;
    for term in items.iter().filter_map(|item| item.proposition.as_ref()) {
        source.push_str(&format!(
            "theorem checked{count} : {term} := by decide +kernel\n#print axioms checked{count}\n"
        ));
        count += 1;
    }
    let mut cmd = Command::new(path);
    cmd.args(["--stdin", "-j1"]);
    count > 0 && run(cmd, &source, count, cancel).await
}

/// Return a separate check for the reader, never a replacement or model message.
pub async fn check(
    question: &str,
    answer: &str,
    cancel: &CancellationToken,
) -> Option<ArithmeticCheck> {
    if question.len().saturating_add(answer.len()) > 8192 || cancel.is_cancelled() {
        return None;
    }
    let items = claims(question, answer);
    if items.is_empty() {
        return None;
    }
    let proved = prove(&items, cancel).await;
    if cancel.is_cancelled() {
        return None;
    }
    let mismatch = items.iter().any(|item| item.mismatch);
    let notices = items
        .into_iter()
        .map(|item| {
            let assurance = if proved && item.proposition.is_some() {
                "Lean verified"
            } else {
                "Exact arithmetic only"
            };
            format!("{} · {assurance}", item.display)
        })
        .collect::<Vec<_>>();
    Some(ArithmeticCheck {
        text: notices.join("\n"),
        mismatch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbolic_review_needs_an_equation_and_a_derivative_cue() {
        assert!(math_cue("Solve y''=y'+y", "y(t)=e^t"));
        assert!(math_cue("", "f(x)=x, f′(x)=1"));
        assert!(math_cue("", r"\frac{dy}{dx}=y"));
        assert!(!math_cue("Why?", "They're equal. 2+2=4"));
        assert!(!math_cue(
            "Describe differential equations",
            "A brief overview."
        ));
    }

    #[test]
    fn point_and_product_labels_never_enter_the_notice_or_proof() {
        let items = claims("", "At u=4: b^3 g(4) = 7+8+3 = 15; b^3 g'(4) = 9-5-3 = 5.");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].display, "Mismatch · 7+8+3 ≠ 15 (left side = 18)");
        assert_eq!(items[1].display, "Mismatch · 9-5-3 ≠ 5 (left side = 1)");
        for (item, (lhs, rhs)) in items.iter().zip([("7+8+3", "15"), ("9-5-3", "5")]) {
            assert!(item.mismatch && item.proposition.is_some());
            assert_eq!(item.proposition, claim(lhs, rhs).unwrap().proposition);
        }
        let items = claims(
            "",
            "At x = -0.5: f(-0.5) = 1/2 = .5\na^-3 h′(2) = 7/4 = 1.75",
        );
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| !item.mismatch));
    }

    #[test]
    fn rejects_conditions_prose_dates_units_and_code_around_evaluations() {
        for answer in [
            "If u=4: b^3 g(4) = 7+8 = 16; b^3 g'(4) = 9-5 = 5.",
            "Suppose b^3 g(4) = 7+8 = 16",
            "At noon: b^3 g(4) = 7+8 = 16",
            "At u=2025-02-13: b^3 g(4) = 7+8 = 16",
            "At u=2025/02: b^3 g(4) = 7+8 = 16",
            "At u=4: b^3 g(4) = 2025-02-13 = 2010",
            "At u=4 s: b^3 g(4) = 7+8 = 16",
            "At u=4: b^3 g(4) = 7+8 = 16 kg",
            "At u=4: b^3 g(4) = 7+u = 16",
            "At u=4: b^3 g(4) = 7+8 = 16;",
            "let u = 4; b^3 g(4) = 7+8 = 16",
            "~~~\nAt u=4: b^3 g(4) = 7+8 = 16\n~~~",
        ] {
            assert!(claims("", answer).is_empty(), "{answer}");
        }
    }

    #[test]
    fn checks_only_closed_arithmetic_inside_a_labelled_evaluation() {
        let items = claims("", "f(2) = 3+5 = 8; e²y'(1)=6+2-4-4-2=-10.");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].display, "3+5 = 8");
        assert_eq!(
            items[1].display,
            "Mismatch · 6+2-4-4-2 ≠ -10 (left side = -2)"
        );
        assert!(items[1].proposition.as_ref().unwrap().contains("∧"));
        for answer in [
            "f(t)=X+3=4",
            "x = 1 + 2 = 3 minutes",
            "a = 1 = 2 = 3",
            "if x = 1 = 3",
            "x == 4",
            "x = 1+1=2;",
            "\x60f(x)=3+5=9\x60",
        ] {
            assert!(claims("", answer).is_empty(), "{answer}");
        }
    }

    #[test]
    fn notices_are_limited_to_the_exact_identity() {
        let q = claims("6 - 4 - 4?", "-10");
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].display, "Mismatch · 6 - 4 - 4 ≠ -10 (left side = -2)");
        assert!(q[0].proposition.as_ref().unwrap().contains("∧"));
        let q = claims("−.25 + 1 / 2", "1/4");
        assert_eq!(q[0].display, "-.25 + 1 / 2 = 1/4");
        let q = claims("", "3 × 4 = 12\n3 * 4 = 12\n1/3 = 0.33\n1000/4=250\n5+5=10");
        assert_eq!(q.len(), 3);
        assert_eq!(q[1].display, "Mismatch · 1/3 ≠ 0.33 (left side = 1/3)");
        assert_eq!(q[2].display, "1000/4 = 250");
        assert_eq!(claims("3/4 - 1/12", "2/3")[0].display, "3/4 - 1/12 = 2/3");
    }

    #[tokio::test]
    async fn skips_prose_dates_code_and_ambiguous_claims() {
        let cancel = CancellationToken::new();
        for (question, answer) in [
            ("1+2", "3 seconds"),
            ("1+2", "3+0"),
            ("What is 1+2?", "3"),
            ("2026-12-16", "1998"),
            ("1789-07-14", "1768"),
            ("12/16/2026", "0"),
            ("", "1/2/24 = 0"),
            ("23", "24"),
            ("", "is 2 + 2 = 3?"),
            ("", "> 1 + 2 = 4"),
            ("", "    2+3=4\n\t1+2=3"),
            ("", "2 + 2 = 4 = 5"),
            ("", "- 5 - 4 = 1"),
            ("", "1. -2 + 3 = 1"),
            ("1. -2 + 3", "1"),
            ("", "````rust\n1 + 2 = 4\n```\n3 + 1 = 4\n````"),
            ("", "~~~\n1=2\n~~~"),
            ("", "1/0=3\n3%2=1\nsqrt(3)=1.73"),
            ("", "1 : Rat = 1\n#eval 3 = 4\n1 + 3 = 4 -- hi"),
            ("1+1", "2\n#eval 3"),
        ] {
            assert!(
                check(question, answer, &cancel).await.is_none(),
                "{question:?} {answer:?}"
            );
        }
        assert!(check(&"x".repeat(8192), "2+2=4", &cancel).await.is_none());
        assert_eq!(
            check("", "sqrt(9)=3\n2^3=8", &cancel).await.unwrap().text,
            "sqrt(9) = 3 · Exact arithmetic only\n2^3 = 8 · Exact arithmetic only"
        );
        cancel.cancel();
        assert!(check("1+2", "4", &cancel).await.is_none());
    }

    #[test]
    fn only_complete_ordered_axiom_reports_pass() {
        let one = "'checked0' depends on axioms: [propext]\n";
        let two = "'checked1' does not depend on any axioms\n";
        assert!(expected(format!("{one}{two}").as_bytes(), 2));
        for bad in [
            one.into(),
            format!("{two}{one}"),
            format!("{one}{two}warning"),
            format!("{one}{one}"),
            format!("{one}{two}\n"),
            format!("{one}'checked1' depends on axioms: [propext, sorryAx]"),
        ] {
            assert!(!expected(bad.as_bytes(), 2));
        }
        assert!(!expected(&[255], 1));
        assert!(!expected(b"", 0));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failure_output_limit_timeout_and_cancellation() {
        let cancel = CancellationToken::new();
        for file in [
            "/usr/bin/false",
            "/usr/bin/true",
            "/usr/bin/yes",
            "/does/not/exist",
        ] {
            assert!(!run(Command::new(file), "", 1, &cancel).await);
        }
        let sleeper = || {
            let mut cmd = Command::new("/bin/sleep");
            cmd.arg("12");
            cmd
        };
        let start = std::time::Instant::now();
        assert!(!run(sleeper(), "", 1, &cancel).await);
        assert!((2..6).contains(&start.elapsed().as_secs()));
        let stop = async {
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancel.cancel();
        };
        let start = std::time::Instant::now();
        let (result, _) = tokio::join!(run(sleeper(), "", 1, &cancel), stop);
        assert!(!result && start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    #[ignore = "requires a trusted Lean 4.19 executable in CONSILIUM_LOCAL_LEAN"]
    async fn real_lean_checks_both_outcomes_and_rejects_false_statement() {
        let cancel = CancellationToken::new();
        let result = check(
            "",
            "6 - 4 - 4=-10\n97/13+41/17-5/8=16351/1768\n-.25=.3",
            &cancel,
        )
        .await
        .unwrap();
        assert!(result.mismatch);
        assert_eq!(
            result.text.matches("Lean verified").count(),
            3,
            "{result:?}"
        );
        assert_eq!(result.text.matches("Mismatch").count(), 2);
        assert!(result.text.contains("left side = -1/4"));
        let result = check("", "2^2=4\n1+2=3", &cancel).await.unwrap();
        assert!(!result.mismatch);
        assert_eq!(
            result.text,
            "2^2 = 4 · Exact arithmetic only\n1+2 = 3 · Lean verified"
        );
        let mut item = claim("1+2", "3").unwrap();
        item.proposition = Some("(1 : Rat) = (2 : Rat)".into());
        assert!(!prove(&[item], &cancel).await);
    }

    #[tokio::test]
    #[ignore = "requires a disabled or missing CONSILIUM_LOCAL_LEAN override"]
    async fn no_lean_assurance_on_fallback() {
        let result = check("1+2", "4", &CancellationToken::new()).await.unwrap();
        assert!(result.mismatch);
        assert_eq!(
            result.text,
            "Mismatch · 1+2 ≠ 4 (left side = 3) · Exact arithmetic only"
        );
    }
}
