//! Check the completed visible answer before committing conversation memory.
//! A correction is a single, isolated text request. No tools or dispatch loop.
use super::{Duration, History, LocalActivity, RequestUi, Session};
use crate::local::tools::checks::{math_cue, symbolic, sympy, MathCheck, MathStatus};

impl Session<'_> {
    pub(in crate::local) async fn review_math(
        &self,
        history: &mut History,
        question: &str,
        answer: &mut String,
        ui: &RequestUi,
    ) -> Option<MathCheck> {
        if ui.cancel.is_cancelled() || !math_cue(question, answer) || sympy().is_none() {
            return None;
        }
        ui.report(LocalActivity::CheckingMath);
        let mut check = symbolic(question, answer, None, &ui.cancel).await;
        if check.status != MathStatus::Mismatch || ui.cancel.is_cancelled() {
            return Some(check);
        }
        ui.preview(&format!("\n[Symbolic check] {}\n", check.detail))
            .await;
        let revision = tokio::select! {
            biased;
            _ = ui.cancel.cancelled() => return None,
            result = tokio::time::timeout(Duration::from_secs(180),
                self.revise(history, &check.detail, ui)) => result.ok().flatten(),
        };
        if let Some(revised) = revision {
            ui.report(LocalActivity::CheckingMath);
            let mut next = symbolic(question, &revised, Some(answer), &ui.cancel).await;
            if next.status == MathStatus::Verified && !ui.cancel.is_cancelled() {
                history.replace_final(&revised);
                next.original = Some(std::mem::replace(answer, revised));
                next.detail = format!(
                    "Revised once. {} Original issue: {}",
                    next.detail, check.detail
                );
                return Some(next);
            }
            check
                .detail
                .push_str(" One revision did not pass the check. The original is shown.");
        } else {
            check
                .detail
                .push_str(" The correction could not finish. The original is shown.");
        }
        Some(check)
    }

    async fn revise(&self, history: &History, issue: &str, ui: &RequestUi) -> Option<String> {
        let mut messages = history.messages();
        // Avoid reinforcing the failed derivation or persisting private feedback.
        messages.last_mut()?["reasoning_content"] = "".into();
        let mut review = History::new(messages);
        review.feedback(&format!(
            "A symbolic check found this contradiction in the last answer: {issue} \
             Give a complete corrected answer to the original request. Keep the user's constraints. \
             Check the derivative or substitute the solution back into the differential equation. \
             Keep the same problem and function names. Only revise conditions you chose yourself. \
             For a constant-coefficient linear ODE, check that a root r gives exp(r t). \
             Do not call tools or repeat actions."
        ));
        let mut body = self
            .prepare(&mut review, false, self.context_tokens, ui)
            .await
            .ok()?;
        let limit = body["max_tokens"].as_u64()?.min(8192);
        body["max_tokens"] = limit.into();
        if let Some(budget) = body["reasoning_budget_tokens"].as_u64() {
            body["reasoning_budget_tokens"] = budget.min(limit * 3 / 4).into();
        }
        ui.report(LocalActivity::Generating {
            window: self.context_tokens,
            output_limit: limit,
        });
        ui.report(LocalActivity::RevisingMath);
        let started = std::time::Instant::now();
        let mut turn = self.stream_turn(&body, ui, None).await.ok()?;
        turn.elapsed = started.elapsed();
        if let Some(event) = turn.usage_event() {
            ui.report(event);
        }
        (turn.invalid.is_none()
            && turn.refusal.is_none()
            && turn.stopped.is_none()
            && turn.finish.as_deref() != Some("length")
            && turn.calls.is_empty()
            && !turn.content.trim().is_empty())
        .then_some(turn.content)
    }
}
