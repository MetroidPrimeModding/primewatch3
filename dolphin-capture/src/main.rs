//! ```text
//! capture discover [--pid N] [--seconds 3]
//! capture record --out FILE [--addr 0x80xxxxxx] [--format delta|raw] [--frames N] [--seconds N]
//!                [--pid N] [--threads N] [--level N]
//!                [--page-size N] [--chunk-frames N] [--group-frames N] [--budget MULT]
//!                [--key-segment BYTES] [--shuffle]
//!                [--keep-scratch] [--exclude ADDR:LEN]...   (the last two: delta only)
//! ```
//! With `-- CMD ARGS...` (last), `record` spawns Dolphin itself, attaches as soon as its CPU
//! thread exists, and terminates it when the capture ends.
//!
//! Without `--addr` the game revision is detected from memory and its
//! `CGraphics::mFrameCounter` is used.
//!
//! By default `delta` leaves out the GX FIFO, the skinning or GPUMemory scratch, the spare
//! framebuffer, the audio sample, stream and effect buffers and the main thread's stack (they read back
//! as zeros); `--keep-scratch` records them.
//!
//! `raw` writes a `memstream::rawcap` file (every frame zstd'd independently, in parallel);
//! `delta` writes the final paged XOR-delta stream directly.

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
  eprintln!("capture supports Linux and Windows only");
  std::process::exit(1);
}

#[cfg(any(target_os = "linux", windows))]
fn main() {
  if let Err(e) = app::run() {
    eprintln!("error: {e}");
    std::process::exit(1);
  }
}

#[cfg(any(target_os = "linux", windows))]
mod app {
  #[cfg(target_os = "linux")]
  use dolphin_capture::linux::{WatchpointDriver, discover_counters, find_dolphin};
  #[cfg(windows)]
  use dolphin_capture::win::{WatchpointDriver, discover_counters, find_dolphin};
  use dolphin_capture::{FrameDriver, stop};
  use memstream::{Config, DeferredRecorder, rawcap};
  use std::collections::BTreeMap;
  use std::fs::File;
  use std::io::{self, BufWriter};
  use std::sync::mpsc::{Receiver, channel, sync_channel};
  use std::sync::{Arc, Mutex};
  use std::thread;
  use std::time::{Duration, Instant};

  fn terminate(child: &mut Option<std::process::Child>) {
    if let Some(mut c) = child.take() {
      let _ = c.kill();
      let _ = c.wait();
    }
  }

  struct Job {
    seq: u64,
    frame_no: u64,
    buf: Vec<u8>,
  }

  #[derive(Default)]
  struct Args {
    pid: Option<i32>,
    addr: Option<u32>,
    out: Option<String>,
    raw: bool,
    frames: Option<u64>,
    seconds: Option<u32>,
    threads: Option<usize>,
    level: Option<i32>,
    page_size: Option<usize>,
    chunk_frames: Option<usize>,
    no_shuffle: bool,
    shuffle: bool,
    keep_scratch: bool,
    group_frames: Option<usize>,
    key_segment: Option<usize>,
    budget: Option<usize>,
    exclude: Vec<(u32, u32)>,
    discover_seconds: Option<f64>,
    cmd: Vec<String>,
  }

  fn parse(rest: impl Iterator<Item = String>) -> io::Result<Args> {
    let bad = |m: String| io::Error::other(m);
    let mut a = Args::default();
    let mut it = rest;
    while let Some(k) = it.next() {
      if k == "--" {
        a.cmd = it.collect();
        break;
      }
      let mut val = || it.next().ok_or_else(|| bad(format!("{k} needs a value")));
      match k.as_str() {
        "--pid" => a.pid = val()?.parse().ok(),
        "--addr" => {
          a.addr = u32::from_str_radix(val()?.trim_start_matches("0x"), 16).ok();
        }
        "--out" => a.out = Some(val()?),
        "--format" => a.raw = val()? == "raw",
        "--frames" => a.frames = val()?.parse().ok(),
        "--seconds" => {
          let v = val()?;
          a.seconds = v.parse().ok();
          a.discover_seconds = v.parse().ok();
        }
        "--threads" => a.threads = val()?.parse().ok(),
        "--level" => a.level = val()?.parse().ok(),
        "--page-size" => a.page_size = val()?.parse().ok(),
        "--chunk-frames" => a.chunk_frames = val()?.parse().ok(),
        "--no-shuffle" => a.no_shuffle = true,
        "--shuffle" => a.shuffle = true,
        "--keep-scratch" => a.keep_scratch = true,
        "--group-frames" => a.group_frames = val()?.parse().ok(),
        "--key-segment" => a.key_segment = val()?.parse().ok(),
        "--budget" => a.budget = val()?.parse().ok(),
        "--exclude" => {
          let v = val()?;
          let (addr, len) = v
            .split_once(':')
            .ok_or_else(|| bad("--exclude ADDR:LEN".into()))?;
          let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok();
          let (addr, len) = hex(addr)
            .zip(hex(len))
            .ok_or_else(|| bad("--exclude takes hex".into()))?;
          a.exclude.push((addr, len));
        }
        other => return Err(bad(format!("unknown argument {other}"))),
      }
    }
    Ok(a)
  }

  pub fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    let a = parse(args)?;
    match cmd.as_str() {
      "discover" => discover(a),
      "record" => record(a),
      _ => Err(io::Error::other(
        "usage: capture discover|record (see source header)",
      )),
    }
  }

  fn discover(a: Args) -> io::Result<()> {
    let pid = a
      .pid
      .or_else(find_dolphin)
      .ok_or_else(|| io::Error::other("no dolphin-emu process found"))?;
    let secs = a.discover_seconds.unwrap_or(3.0);
    eprintln!("sampling pid {pid} for {secs}s (game must be running)...");
    for (addr, n) in discover_counters(pid, secs)?.into_iter() {
      println!("0x{addr:08x}  {n} increments");
    }
    Ok(())
  }

  fn record(a: Args) -> io::Result<()> {
    let out = a
      .out
      .clone()
      .ok_or_else(|| io::Error::other("--out is required"))?;
    let mut child = None;
    let pid = match a.cmd.split_first() {
      Some((exe, rest)) => {
        let c = std::process::Command::new(exe).args(rest).spawn()?;
        let pid = c.id() as i32;
        child = Some(c);
        Some(pid)
      }
      None => a.pid,
    };
    stop::install_handlers(a.seconds);
    let timeout = if child.is_some() {
      Duration::from_secs(120)
    } else {
      Duration::ZERO
    };
    let mut driver = match WatchpointDriver::attach_retry(pid, a.addr, timeout) {
      Ok(d) => d,
      Err(e) => {
        terminate(&mut child);
        return Err(e);
      }
    };
    let mem_size = driver.mem_size();

    let threads = a
      .threads
      .unwrap_or_else(|| thread::available_parallelism().map_or(4, |n| n.get().min(8)));
    let workers = if !a.raw { 1 } else { threads };
    let nbuf = workers * 2 + 3;

    let (free_tx, free_rx) = channel::<Vec<u8>>();
    for _ in 0..nbuf {
      free_tx.send(vec![0u8; mem_size]).unwrap();
    }
    let (job_tx, job_rx) = sync_channel::<Job>(nbuf);
    let file = BufWriter::with_capacity(1 << 20, File::create(&out)?);

    let consumer: thread::JoinHandle<io::Result<()>> = if !a.raw {
      let mut cfg = Config::new(mem_size);
      cfg.page_size = a.page_size.unwrap_or(cfg.page_size);
      cfg.chunk_frames = a.chunk_frames.unwrap_or(cfg.chunk_frames);
      cfg.group_frames = a.group_frames.unwrap_or(cfg.group_frames);
      cfg.key_segment = a.key_segment.unwrap_or(cfg.key_segment);
      cfg.max_chain_bytes = a.budget.unwrap_or(0) * mem_size;
      cfg.zstd_level = a.level.unwrap_or(cfg.zstd_level);
      cfg.shuffle = a.shuffle;
      let explicit: Vec<_> = a
        .exclude
        .iter()
        .map(|&(addr, len)| {
          let start = (addr & 0x7FFF_FFFF) as usize;
          start..(start + len as usize).min(mem_size)
        })
        .collect();
      let keep_scratch = a.keep_scratch;
      let version = driver.version();
      cfg.exclude = explicit;
      if !keep_scratch {
        match version {
          Some(v) => eprintln!(
            "excluding scratch memory for {} (use --keep-scratch to record them)",
            v.id
          ),
          None => {
            eprintln!("warning: revision not recognised, recording scratch memory")
          }
        }
      }
      let mut rec = DeferredRecorder::new(file, cfg, move |mem: &[u8]| {
        version
          .filter(|_| !keep_scratch)
          .map_or_else(Vec::new, |v| v.transient_ranges(mem))
      });
      thread::spawn(move || {
        for mut job in job_rx {
          if let Some(v) = version.filter(|_| !keep_scratch) {
            v.clear_audio_buffers(&mut job.buf);
          }
          rec.push_frame(job.frame_no, 0, &job.buf)?;
          let _ = free_tx.send(job.buf);
        }
        rec.finish()?;
        Ok(())
      })
    } else {
      raw_pipeline(
        file,
        mem_size,
        workers,
        a.level.unwrap_or(1),
        job_rx,
        free_tx,
      )?
    };

    let start = Instant::now();
    let mut stall = Duration::ZERO;
    let mut seq = 0u64;
    let mut failure = None;
    while a.frames.is_none_or(|n| seq < n) && !stop::requested() {
      let t = Instant::now();
      let Ok(mut buf) = free_rx.recv() else { break };
      stall += t.elapsed();
      match driver.next_frame(&mut buf) {
        Ok(Some(info)) => {
          let frame_no = info.frame_no;
          if job_tx.send(Job { seq, frame_no, buf }).is_err() {
            break;
          }
          seq += 1;
          if seq.is_multiple_of(300) {
            eprintln!(
              "{seq} frames ({:.0} fps)",
              seq as f64 / start.elapsed().as_secs_f64()
            );
          }
        }
        Ok(None) => break,
        Err(e) => {
          failure = Some(e);
          break;
        }
      }
    }
    let capture_secs = start.elapsed().as_secs_f64();
    // Release Dolphin before the (possibly slow) drain.
    drop(driver);
    terminate(&mut child);
    drop(job_tx);
    let t = Instant::now();
    consumer
      .join()
      .map_err(|_| io::Error::other("consumer panicked"))??;
    if let Some(e) = failure {
      return Err(e);
    }

    let size = std::fs::metadata(&out)?.len();
    println!(
      "{seq} frames in {capture_secs:.1}s ({:.0} fps), emulator waited {:.1}s for a free buffer, drain {:.1}s",
      seq as f64 / capture_secs,
      stall.as_secs_f64(),
      t.elapsed().as_secs_f64()
    );
    println!(
      "{out}: {:.1} MiB ({:.2} MiB/frame)",
      size as f64 / 1048576.0,
      size as f64 / 1048576.0 / seq.max(1) as f64
    );
    Ok(())
  }

  /// N compressor threads feeding one ordered writer.
  fn raw_pipeline(
    file: BufWriter<File>,
    mem_size: usize,
    workers: usize,
    level: i32,
    job_rx: Receiver<Job>,
    free_tx: std::sync::mpsc::Sender<Vec<u8>>,
  ) -> io::Result<thread::JoinHandle<io::Result<()>>> {
    let job_rx = Arc::new(Mutex::new(job_rx));
    let (done_tx, done_rx) = channel::<(u64, u64, Vec<u8>)>();
    let mut handles = Vec::new();
    for _ in 0..workers {
      let (rx, tx, free) = (job_rx.clone(), done_tx.clone(), free_tx.clone());
      let mut comp = rawcap::FrameCompressor::new(level)?;
      handles.push(thread::spawn(move || -> io::Result<()> {
        loop {
          let Ok(job) = rx.lock().unwrap().recv() else {
            return Ok(());
          };
          let c = comp.compress(&job.buf)?;
          let _ = free.send(job.buf);
          if tx.send((job.seq, job.frame_no, c)).is_err() {
            return Ok(());
          }
        }
      }));
    }
    drop(done_tx);
    let mut w = rawcap::Writer::new(file, mem_size, level)?;
    Ok(thread::spawn(move || {
      let mut pending = BTreeMap::new();
      let mut next = 0u64;
      for (seq, frame_no, c) in done_rx {
        pending.insert(seq, (frame_no, c));
        while let Some((frame_no, c)) = pending.remove(&next) {
          w.push_compressed(frame_no, 0, &c)?;
          next += 1;
        }
      }
      w.finish()?;
      for h in handles {
        h.join()
          .map_err(|_| io::Error::other("worker panicked"))??;
      }
      Ok(())
    }))
  }
}
