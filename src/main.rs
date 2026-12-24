mod app;
mod ctx;
mod defs;
mod gl;
mod inspector;
mod mem;
mod object_filter;
mod structs;
#[cfg(test)]
mod test_support;
mod toast;
mod trace;
mod ui_state;
mod world;

fn main() -> Result<(), Box<dyn std::error::Error>> {
  #[cfg(any(target_os = "linux", windows))]
  if let Some(result) = mem::live_reader::run_helper_if_requested() {
    return result.map_err(Into::into);
  }
  if let Some(result) = trace::run_if_requested() {
    return result.map_err(Into::into);
  }
  app::run()
}
