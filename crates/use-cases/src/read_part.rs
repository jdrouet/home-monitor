use std::convert::Infallible;
use std::time::Duration;

use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::ReadError;

/// How long a part has to answer a read.
pub const READ_LIMIT: Duration = Duration::from_secs(5);

/// Runs `work` in its own task, so that a panic or a hang stays there. Giving up,
/// or dropping the returned future, aborts it.
pub async fn read_part<T, E>(
    work: impl Future<Output = Result<T, E>> + Send + 'static,
) -> Result<T, ReadError<E>>
where
    T: Send + 'static,
    E: Send + 'static,
{
    let mut task = JoinSet::new();
    task.spawn(work);
    answer(task).await?.map_err(ReadError::Failed)
}

/// Like [`read_part`], on the blocking pool. A read that has started cannot be
/// aborted: it runs to its end and its result is dropped.
pub async fn read_part_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ReadError<Infallible>> {
    let mut task = JoinSet::new();
    task.spawn_blocking(work);
    answer(task).await
}

async fn answer<T: 'static, E>(mut task: JoinSet<T>) -> Result<T, ReadError<E>> {
    match timeout(READ_LIMIT, task.join_next()).await {
        Ok(Some(Ok(answer))) => Ok(answer),
        Ok(Some(Err(_)) | None) => Err(ReadError::Stopped),
        Err(_) => Err(ReadError::TimedOut),
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::future::pending;
    use std::io;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use tokio::sync::{Notify, oneshot};
    use tokio::time::{Instant, advance, timeout};

    use crate::ReadError;

    use super::{READ_LIMIT, read_part, read_part_blocking};

    /// Bounds a blocked fake, should the test never release it.
    const BLOCKED: Duration = Duration::from_secs(10);

    #[tokio::test(start_paused = true)]
    async fn a_pending_read_times_out_at_the_limit() {
        let start = Instant::now();
        let read = read_part(pending::<Result<(), Infallible>>());
        let answer = timeout(Duration::from_secs(60), read)
            .await
            .expect("the read gives up");
        assert_eq!(answer, Err(ReadError::TimedOut));
        assert_eq!(start.elapsed(), READ_LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_blocking_read_times_out() {
        let (release, released) = mpsc::channel::<()>();
        let started = Arc::new(Notify::new());
        let signal = Arc::clone(&started);
        let read = read_part_blocking(move || {
            signal.notify_one();
            let _ = released.recv_timeout(BLOCKED);
            7
        });
        // Advancing before the read runs would abort it before it starts.
        let (answer, ()) = tokio::join!(read, async {
            let signalled = timeout(Duration::from_secs(1), started.notified()).await;
            signalled.expect("the read starts");
            advance(READ_LIMIT).await;
        });
        assert_eq!(answer, Err(ReadError::TimedOut));
        drop(release);
    }

    // Real time: a read that blocks its own thread needs other workers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_blocked_async_read_times_out() {
        let (release, released) = mpsc::channel::<()>();
        let answer = read_part(async move {
            let _ = released.recv_timeout(BLOCKED);
            Ok::<_, Infallible>(7)
        })
        .await;
        assert_eq!(answer, Err(ReadError::TimedOut));
        drop(release);
    }

    #[tokio::test]
    async fn a_panicking_read_is_stopped_without_the_panic_message() {
        let answer = read_part_blocking(|| -> () { panic!("SENTINEL") }).await;
        let error = answer.expect_err("the read panicked");
        assert_eq!(error, ReadError::Stopped);
        assert!(!error.to_string().contains("SENTINEL"));
        assert!(!format!("{error:?}").contains("SENTINEL"));
    }

    #[tokio::test]
    async fn a_failed_read_keeps_the_source_text() {
        let answer = read_part(async { Err::<(), _>(io::Error::other("disk on fire")) }).await;
        let error = answer.expect_err("the read failed");
        assert_eq!(error.to_string(), "disk on fire");
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_caller_ends_the_read() {
        let (alive, ended) = oneshot::channel::<()>();
        let read = read_part(async move {
            let _alive = alive;
            pending::<Result<(), Infallible>>().await
        });
        assert!(timeout(Duration::from_millis(10), read).await.is_err());
        let closed = timeout(Duration::from_secs(5), ended).await;
        assert!(closed.expect("the read ends").is_err());
    }
}
