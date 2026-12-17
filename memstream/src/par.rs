use std::io;
use std::sync::Mutex;
use std::thread;

/// Runs `f` over `items` on up to `threads` threads and returns the results in item order.
/// Items are claimed first-come first-served, so uneven task sizes balance out.
pub fn par_map<T: Send, R: Send>(
  items: Vec<T>,
  threads: usize,
  f: impl Fn(T) -> io::Result<R> + Sync,
) -> io::Result<Vec<R>> {
  let n = items.len();
  if threads <= 1 || n <= 1 {
    return items.into_iter().map(f).collect();
  }
  let queue = Mutex::new(items.into_iter().enumerate().rev().collect::<Vec<_>>());
  let out: Mutex<Vec<Option<R>>> = Mutex::new((0..n).map(|_| None).collect());
  let err: Mutex<Option<io::Error>> = Mutex::new(None);
  thread::scope(|s| {
    for _ in 0..threads.min(n) {
      s.spawn(|| {
        loop {
          // Bind first: a guard in a `while let` scrutinee would be held through the body.
          let next = queue.lock().unwrap().pop();
          let Some((i, item)) = next else { break };
          match f(item) {
            Ok(r) => out.lock().unwrap()[i] = Some(r),
            Err(e) => {
              err.lock().unwrap().get_or_insert(e);
              queue.lock().unwrap().clear();
            }
          }
        }
      });
    }
  });
  if let Some(e) = err.into_inner().unwrap() {
    return Err(e);
  }
  Ok(out.into_inner().unwrap().into_iter().flatten().collect())
}

pub fn default_threads() -> usize {
  thread::available_parallelism().map_or(1, |n| n.get().min(8))
}
