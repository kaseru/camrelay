//! `camrelay record`: pull a stream for N seconds into an fMP4 file (stage 2 test tool).

use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;

use crate::fmp4::{Timeline, init_segment};
use crate::live::{Live, Out};
use crate::log;
use crate::rtsp::Source;

pub async fn run(src: Source, secs: u64, out: &str) -> Result<(), String> {
    let mut file = tokio::fs::File::create(out).await.map_err(|e| format!("{out}: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut timeline = Timeline::new();
    let mut init: Option<Vec<u8>> = None;
    let mut frames = 0u64;
    let mut backoff = 1u64;

    while Instant::now() < deadline {
        log!("connecting to {}:{} ({:?})", src.host, src.port, src.mode);
        let live = tokio::time::timeout_at(deadline.into(), Live::open(&src)).await;
        let mut live = match live {
            Err(_) => break,
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                log!("error: {e}; retrying in {backoff} s");
                tokio::time::sleep(Duration::from_secs(backoff).min(deadline - Instant::now().min(deadline))).await;
                backoff = (backoff * 2).min(30);
                continue;
            }
        };
        let (w, h) = live.describe.dimensions();
        log!("playing {} {}x{}", live.describe.codec.name(), w, h);
        backoff = 1;
        timeline.reset_source();
        loop {
            let next = tokio::time::timeout_at(deadline.into(), live.next()).await;
            match next {
                Err(_) => break,
                Ok(Err(e)) => {
                    log!("error: {e}; reconnecting");
                    break;
                }
                Ok(Ok(Out::Init(p))) => {
                    let seg = init_segment(&p);
                    match &init {
                        None => {
                            file.write_all(&seg).await.map_err(|e| e.to_string())?;
                            log!("codec {}", p.codec_string());
                            init = Some(seg);
                        }
                        Some(old) if *old != seg => log!("warning: stream parameters changed mid-recording"),
                        _ => {}
                    }
                }
                Ok(Ok(Out::Frame(f))) => {
                    if init.is_none() {
                        continue;
                    }
                    if let Some((seg, _)) = timeline.push(f.rtp_ts, f.key, f.data) {
                        file.write_all(&seg).await.map_err(|e| e.to_string())?;
                        frames += 1;
                    }
                }
            }
        }
        if let Some((seg, _)) = timeline.flush() {
            file.write_all(&seg).await.map_err(|e| e.to_string())?;
            frames += 1;
        }
        if Instant::now() >= deadline {
            live.close().await;
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    log!("wrote {frames} frames to {out}");
    Ok(())
}
