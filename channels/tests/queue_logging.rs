//! A separate target keeps the worker's debug callsite independent of other
//! tests registering tracing subscribers (including the bridge's global one).
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use future_channel::bridge::{Conversations, Job, ReplySink, SubmitOutcome, TurnOutcome};

struct Sink;

#[async_trait::async_trait]
impl ReplySink for Sink {
    async fn finish(&self, _: &TurnOutcome) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn evicted_workers_log_their_exit() {
    let writer = Arc::new(StdMutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let writer = writer.clone();
            move || WriterGuard(writer.clone())
        })
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let conversations = Conversations::new(Arc::new(|_, _| Box::pin(async {})))
        .with_limits(4, 2)
        .with_idle_timeout(Duration::ZERO);
    for index in 0..4 {
        let job = Job {
            conversation: format!("c{index}"),
            channel: "testchannel".into(),
            session_id: "s1".into(),
            reply_to: Default::default(),
            text: "hi".into(),
            images: Vec::new(),
            sink: Arc::new(Sink),
        };
        assert_eq!(conversations.submit(job).await, SubmitOutcome::Accepted);
    }
    assert_eq!(conversations.len().await, 2);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let logged = String::from_utf8_lossy(&writer.lock().unwrap()).into_owned();
            if logged.matches("conversation worker stopped").count() == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both workers must report their exit");
}

/// A `Write` that appends to a shared buffer, so a test can read what the
/// subscriber wrote.
struct WriterGuard(Arc<StdMutex<Vec<u8>>>);

impl std::io::Write for WriterGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn the_log_writer_flushes_cleanly() {
    use std::io::Write as _;
    let writer = Arc::new(StdMutex::new(Vec::new()));
    let mut guard = WriterGuard(writer.clone());
    guard.write_all(b"abc").unwrap();
    guard.flush().unwrap();
    assert_eq!(&*writer.lock().unwrap(), b"abc");
}
