use domain::AlertState;
use tokio::sync::watch;
use tokio::sync::watch::error::RecvError;
use use_cases::AlertReader;

/// The alert state the alerter last published, `None` until it has loaded it.
pub struct AlertView(pub watch::Receiver<Option<AlertState>>);

impl AlertReader for AlertView {
    type Error = RecvError;

    async fn alerts(&self) -> Result<AlertState, RecvError> {
        let mut report = self.0.clone();
        let state = report.wait_for(Option::is_some).await?;
        Ok(state.clone().expect("waited for a state"))
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::time::Duration;

    use domain::{AlertState, ImportJob, Timestamp};
    use tokio::sync::watch;
    use tokio::time::timeout;
    use use_cases::AlertReader;

    use super::AlertView;

    #[tokio::test(start_paused = true)]
    async fn the_view_waits_for_the_first_state() {
        let (sender, receiver) = watch::channel(None);
        let view = AlertView(receiver);
        let mut read = pin!(view.alerts());
        let early = timeout(Duration::from_secs(1), &mut read).await;
        assert!(early.is_err(), "still waiting");
        let mut state = AlertState::default();
        state
            .garmin_imports
            .insert(ImportJob::Workouts, Timestamp::from_micros(7));
        sender.send_replace(Some(state.clone()));
        let answer = timeout(Duration::from_secs(1), read).await;
        assert_eq!(answer.expect("answers").expect("has a state"), state);
    }

    #[tokio::test(start_paused = true)]
    async fn a_view_of_an_alerter_that_ended_before_any_state_fails() {
        let (sender, receiver) = watch::channel(None);
        drop(sender);
        let view = AlertView(receiver);
        let answer = timeout(Duration::from_secs(1), view.alerts()).await;
        assert!(answer.expect("answers").is_err());
    }
}
