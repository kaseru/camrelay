// Live fMP4-over-WebSocket player using Media Source Extensions
// (ManagedMediaSource on iPhone, iOS 17.1+).

const MS = window.ManagedMediaSource || window.MediaSource;
// Live-edge policy. Video arrives frame by frame over the network (often through a tunnel),
// so it comes in bursts: keep a small cushion instead of playing right at the edge, catch up
// by playing slightly faster, and only jump when far behind. Jumping and running dry are what
// make live video look jerky.
const TARGET = 0.8; // seconds of video kept ahead of the playhead
const FAST_ABOVE = TARGET + 0.7; // behind by more than this: play a bit faster
const FAST_RATE = 1.08;
const SLOW_BELOW = TARGET / 2; // cushion running low: play a bit slower
const SLOW_RATE = 0.95;
const MAX_LAG = 5.0; // behind by more than this: jump to the cushion
const KEEP_BEHIND = 10; // seconds of played video kept in the buffer

export function canPlay() {
  return !!MS;
}

export function isOldIphone() {
  return /iP(hone|ad|od)/.test(navigator.userAgent) && !MS;
}

// Statuses after which reconnecting makes no sense until something changes.
const TERMINAL = new Set(['auth', 'disabled', 'forbidden', 'notfound', 'gone', 'codec', 'unsupported', 'unsupported_hevc']);

export class Player {
  constructor(video, camId, onState) {
    this.video = video;
    this.camId = camId;
    this.onState = onState;
    this.ws = null;
    this.running = false;
    this.retry = 0;
    this.timer = null;
    video.muted = true;
    video.playsInline = true;
    video.autoplay = true;
    video.disableRemotePlayback = true; // required for ManagedMediaSource
    video.setAttribute('playsinline', '');
    video.setAttribute('muted', '');
    // Ran dry: hold until a cushion has built up again, so playback resumes smoothly
    // instead of stuttering frame by frame at the live edge.
    video.addEventListener('waiting', () => {
      if (!this.sb) return;
      this.buffering = true;
      video.pause();
    });
  }

  setState(s) {
    if (this.state === s) return;
    this.state = s;
    this.onState(s);
  }

  start() {
    if (this.running) return;
    this.running = true;
    this.retry = 0;
    this.connect();
  }

  stop() {
    this.running = false;
    clearTimeout(this.timer);
    clearInterval(this.watch);
    this.closeWs();
    this.resetMedia();
    this.setState('stopped');
  }

  closeWs() {
    if (this.ws) {
      this.ws.onclose = this.ws.onmessage = this.ws.onerror = null;
      try { this.ws.close(); } catch (_) { /* already closed */ }
      this.ws = null;
    }
  }

  resetMedia() {
    this.queue = [];
    this.sb = null;
    this.codec = null;
    this.buffering = true;
    this.started = false;
    this.video.playbackRate = 1;
    if (this.ms) {
      this.ms = null;
      this.video.removeAttribute('src');
      try { this.video.srcObject = null; } catch (_) { /* not supported */ }
      this.video.load();
    }
    if (this.url) {
      URL.revokeObjectURL(this.url);
      this.url = null;
    }
  }

  connect() {
    if (!this.running) return;
    if (!MS) {
      this.setState('unsupported');
      return;
    }
    this.setState(this.retry ? 'retrying' : 'connecting');
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${proto}//${location.host}/ws/cam/${this.camId}`);
    ws.binaryType = 'arraybuffer';
    this.ws = ws;
    this.lastData = Date.now();
    this.serverStatus = null;
    ws.onmessage = (e) => this.onMessage(e.data);
    ws.onclose = () => this.onClose();
    ws.onerror = () => {};
    clearInterval(this.watch);
    // Stall watchdog: no video for 10 s while we think we are live -> reconnect.
    this.watch = setInterval(() => {
      if (this.state === 'live' && Date.now() - this.lastData > 10000) {
        this.closeWs();
        this.onClose();
      }
    }, 2000);
  }

  onClose() {
    this.ws = null;
    if (!this.running) return;
    const s = this.serverStatus;
    if (s === 'unauthorized' || s === 'kicked') {
      this.running = false;
      this.setState(s);
      return;
    }
    if (TERMINAL.has(s)) {
      this.running = false;
      this.setState(s);
      return;
    }
    this.resetMedia();
    let delay;
    if (s === 'busy') {
      this.setState('busy');
      delay = 10000;
    } else if (s === 'reconfig' || s === 'stopped') {
      delay = 300;
    } else {
      this.retry++;
      this.setState('retrying');
      delay = Math.min(15000, 1000 * 2 ** Math.min(this.retry - 1, 4));
    }
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.connect(), delay);
  }

  onMessage(data) {
    if (typeof data === 'string') {
      let m;
      try { m = JSON.parse(data); } catch (_) { return; }
      if (m.t === 'status') {
        this.serverStatus = m.s;
        if (m.s === 'retrying') this.setState('retrying');
        else if (m.s === 'connecting' && this.state !== 'live') this.setState('connecting');
      } else if (m.t === 'codec') {
        this.setupMedia(m.codec);
      }
      return;
    }
    this.lastData = Date.now();
    if (!this.ms) return;
    this.queue.push(data);
    this.pump();
  }

  setupMedia(codec) {
    const type = `video/mp4; codecs="${codec}"`;
    if (!MS.isTypeSupported(type)) {
      // H.265 is passed through untouched: only devices with an HEVC decoder can play it.
      this.serverStatus = /^(hvc1|hev1)/.test(codec) ? 'unsupported_hevc' : 'unsupported';
      this.closeWs();
      this.onClose();
      return;
    }
    if (this.ms && this.codec === codec) return; // same codec: the new init segment just follows
    this.resetMedia();
    this.codec = codec;
    this.queue = [];
    const ms = new MS();
    this.ms = ms;
    if (window.ManagedMediaSource && ms instanceof window.ManagedMediaSource) {
      this.video.srcObject = ms;
    } else {
      this.url = URL.createObjectURL(ms);
      this.video.src = this.url;
    }
    ms.addEventListener('sourceopen', () => {
      if (this.ms !== ms) return;
      try {
        this.sb = ms.addSourceBuffer(type);
        this.sb.mode = 'segments';
        this.sb.addEventListener('updateend', () => this.afterAppend());
        this.pump();
      } catch (_) {
        this.serverStatus = 'unsupported';
        this.closeWs();
        this.onClose();
      }
    }, { once: true });
  }

  pump() {
    const sb = this.sb;
    if (!sb || sb.updating || !this.queue.length) return;
    // A queue this long means the device cannot keep up: reconnect, the server restarts at a keyframe.
    if (this.queue.length > 90) {
      this.closeWs();
      this.onClose();
      return;
    }
    const chunk = this.queue.shift();
    try {
      sb.appendBuffer(chunk);
    } catch (e) {
      if (e.name === 'QuotaExceededError') this.trim(true);
      else {
        this.closeWs();
        this.onClose();
      }
    }
  }

  afterAppend() {
    const v = this.video;
    const b = this.sb && this.sb.buffered;
    if (b && b.length) {
      const end = b.end(b.length - 1);
      const start = b.start(0);
      // First frames (the server sends the cached GOP from its keyframe) or far behind: jump
      // to the cushion. Never seek in normal playback, a seek is a visible hitch.
      if (!this.started || v.currentTime < start || end - v.currentTime > MAX_LAG) {
        v.currentTime = Math.max(start, end - TARGET);
        this.started = true;
      }
      // Stuck in a small hole in the buffer (frames missing from the source): skip it, the
      // browser would otherwise wait there forever.
      const t = v.currentTime;
      let inside = false;
      for (let i = 0; i < b.length && !inside; i++) inside = b.start(i) <= t + 0.01 && t < b.end(i);
      if (!inside) {
        for (let i = 0; i < b.length; i++) {
          if (b.start(i) > t && b.start(i) - t < 1) {
            v.currentTime = b.start(i) + 0.01;
            break;
          }
        }
      }
      const lag = end - v.currentTime;
      if (this.buffering) {
        if (lag >= TARGET) {
          this.buffering = false;
          v.play().catch(() => {});
        }
      } else if (v.paused) {
        v.play().catch(() => {});
      }
      // Smooth catch-up after a burst, and a slight slow-down when the cushion runs low (the camera
      // often delivers a little slower than its own timestamps say), with hysteresis so the
      // rate does not flap. Changes of a few percent are not visible; a freeze is.
      let rate = v.playbackRate;
      if (lag > FAST_ABOVE) rate = FAST_RATE;
      else if (lag < SLOW_BELOW) rate = SLOW_RATE;
      else if ((rate > 1 && lag < TARGET + 0.2) || (rate < 1 && lag > TARGET)) rate = 1;
      if (v.playbackRate !== rate) v.playbackRate = rate;
      if (this.state !== 'live' && end > start) this.setState('live');
      this.retry = 0;
    }
    if (!this.trim(false)) this.pump();
  }

  // Remove played video so the buffer does not grow forever. Returns true if a remove started.
  trim(force) {
    const sb = this.sb;
    if (!sb || sb.updating || !sb.buffered.length) return false;
    const start = sb.buffered.start(0);
    const cut = this.video.currentTime - (force ? 2 : KEEP_BEHIND);
    if (cut - start > (force ? 0.5 : 10)) {
      try {
        sb.remove(start, cut);
        return true;
      } catch (_) {
        return false;
      }
    }
    return false;
  }
}
