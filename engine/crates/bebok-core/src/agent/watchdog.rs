use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Decision about whether to restart a child task.
pub struct WatchdogDecision {
    pub should_restart: bool,
    pub reason: Option<String>,
    pub restart_count: u32,
}

/// Determine whether a child should be restarted based on the current
/// verdict.
pub fn should_restart(
    verdict: &str,
    snapshot_unchanged: bool,
    restarts: u32,
    max_restarts: u32,
) -> Option<String> {
    if restarts >= max_restarts {
        return None;
    }
    if verdict == "looping" || verdict == "wandering" {
        return Some(format!(
            "child verdict: {verdict} — restarting with adjusted prompt"
        ));
    }
    if snapshot_unchanged {
        return Some("child silent — no progress for watchdog interval — restarting".to_string());
    }
    None
}

/// Snapshot the loop compares across ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProgressSnapshot {
    pub tool_calls: usize,
    pub steps: usize,
    pub activity: u64,
}

/// Watchdog loop for one child task. Ticks every `watchdog_secs`, asks
/// `snapshot_fn` for the current progress, and sends a restart reason
pub async fn watchdog_loop<F>(
    mut snapshot_fn: F,
    done: CancellationToken,
    tx: mpsc::Sender<String>,
    max_restarts: u32,
    restarts: u32,
    watchdog_secs: u64,
) where
    F: FnMut() -> (ProgressSnapshot, String) + Send + 'static,
{
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(watchdog_secs.max(1)));
    interval.tick().await;
    let mut prev: Option<ProgressSnapshot> = None;

    loop {
        interval.tick().await;
        if done.is_cancelled() {
            break;
        }
        let (snap, verdict) = snapshot_fn();
        let unchanged = prev.is_some_and(|p| p == snap);
        prev = Some(snap);
        if let Some(reason) = should_restart(&verdict, unchanged, restarts, max_restarts) {
            let _ = tx.send(reason).await;
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looping_triggers_restart() {
        assert_eq!(
            should_restart("looping", false, 0, 2),
            Some("child verdict: looping — restarting with adjusted prompt".to_string())
        );
    }

    #[test]
    fn limit_reached_no_restart() {
        assert_eq!(should_restart("looping", false, 2, 2), None);
    }

    #[tokio::test]
    async fn a_busy_cli_child_is_not_restarted() {
        let (tx, mut rx) = mpsc::channel(1);
        let done = CancellationToken::new();
        let done2 = done.clone();
        let tick = std::sync::atomic::AtomicU64::new(0);
        let handle = tokio::spawn(watchdog_loop(
            move || {
                let activity = tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                (
                    ProgressSnapshot {
                        tool_calls: 0,
                        steps: 1,
                        activity,
                    },
                    "ok".to_string(),
                )
            },
            done2,
            tx,
            2,
            0,
            1,
        ));
        let signalled = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()).await;
        assert!(
            signalled.is_err(),
            "a child whose activity keeps growing must not be restarted: {signalled:?}"
        );
        done.cancel();
        handle.await.expect("loop must exit cleanly");
    }

    #[tokio::test]
    async fn loop_signals_silent_child() {
        let (tx, mut rx) = mpsc::channel(1);
        let done = CancellationToken::new();
        let done2 = done.clone();
        let handle = tokio::spawn(watchdog_loop(
            || {
                (
                    ProgressSnapshot {
                        tool_calls: 3,
                        steps: 5,
                        activity: 9,
                    },
                    "ok".to_string(),
                )
            },
            done2,
            tx,
            2,
            0,
            1,
        ));
        let reason = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("watchdog must signal within 5s")
            .expect("channel must stay open");
        assert!(reason.contains("silent"), "unexpected reason: {reason}");
        done.cancel();
        handle.await.expect("loop must exit cleanly");
    }
}
