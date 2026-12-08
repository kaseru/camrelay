//! One live H.264 stream from a device: RTSP session + depacketizer.

use crate::rtsp::{Describe, Error, Result, Session, Source};
use crate::video::{Depacketizer, Frame, Params};

pub enum Out {
    /// New (or first) parameter sets: emit an init segment before the next frame.
    Init(Params),
    Frame(Frame),
}

pub struct Live {
    sess: Session,
    dep: Depacketizer,
    sent_gen: Option<u32>,
    pub describe: Describe,
}

impl Live {
    pub async fn open(src: &Source) -> Result<Live> {
        let mut sess = Session::connect(src).await?;
        let describe = sess.describe().await?;
        let Some(kind) = describe.kind() else {
            return Err(Error::Codec(describe.codec.name()));
        };
        sess.play(&describe).await?;
        let dep = Depacketizer::new(kind, describe.vps.clone(), describe.sps.clone(), describe.pps.clone());
        Ok(Live { sess, dep, sent_gen: None, describe })
    }

    pub async fn next(&mut self) -> Result<Out> {
        loop {
            if self.dep.has_ready() {
                if self.sent_gen != Some(self.dep.params_gen)
                    && let Some(p) = self.dep.params()
                {
                    self.sent_gen = Some(self.dep.params_gen);
                    return Ok(Out::Init(p));
                }
                if let Some(f) = self.dep.pop() {
                    return Ok(Out::Frame(f));
                }
            }
            let pkt = self.sess.next_rtp().await?;
            self.dep.push_rtp(&pkt);
        }
    }

    pub async fn close(self) {
        self.sess.teardown().await;
    }
}
