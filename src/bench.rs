//! Formats every markdown file in a directory a number of times and reports how
//! long it took, the way the plugin formats them (with an arena pool).
//!
//! MD_BENCH_DIR=<dir> [MD_BENCH_ITERATIONS=10] [MD_BENCH_TEXT_WRAP=maintain] \
//!   cargo test --release --lib bench -- --ignored --nocapture

use std::time::Instant;

use dprint_core::configuration::resolve_global_config;
use dprint_core::configuration::ConfigKeyMap;
use dprint_core::configuration::ConfigKeyValue;
use dprint_core::formatting::ArenaPool;

use crate::configuration::resolve_config;
use crate::format_text::format_text_with_arena_pool;

#[test]
#[ignore]
#[allow(clippy::print_stdout)]
fn bench() {
  let dir = std::env::var("MD_BENCH_DIR").unwrap();
  let iterations = std::env::var("MD_BENCH_ITERATIONS")
    .map(|s| s.parse::<usize>().unwrap())
    .unwrap_or(10);
  let text_wrap = std::env::var("MD_BENCH_TEXT_WRAP").unwrap_or_else(|_| "maintain".to_string());

  let mut paths = std::fs::read_dir(dir)
    .unwrap()
    .map(|e| e.unwrap().path())
    .filter(|p| p.extension().is_some_and(|e| e == "md"))
    .collect::<Vec<_>>();
  paths.sort();
  let files = paths
    .iter()
    .map(|p| std::fs::read_to_string(p).unwrap())
    .collect::<Vec<_>>();
  let total_bytes = files.iter().map(|f| f.len()).sum::<usize>();

  let mut config_map = ConfigKeyMap::new();
  config_map.insert("textWrap".to_string(), ConfigKeyValue::from_str(&text_wrap));
  // ex. MD_BENCH_CONFIG=lineWidth=40,wrapUnspacedScripts=true
  for pair in std::env::var("MD_BENCH_CONFIG")
    .unwrap_or_default()
    .split(',')
    .filter(|p| !p.is_empty())
  {
    let (key, value) = pair.split_once('=').unwrap();
    let value = match value {
      "true" | "false" => ConfigKeyValue::from_bool(value == "true"),
      _ => match value.parse::<i32>() {
        Ok(number) => ConfigKeyValue::from_i32(number),
        Err(_) => ConfigKeyValue::from_str(value),
      },
    };
    config_map.insert(key.to_string(), value);
  }
  let global_config = resolve_global_config(&mut ConfigKeyMap::new()).config;
  let config = resolve_config(config_map, &global_config).config;

  // the outputs are written out so that a change can be checked for what it formats differently
  let out_dir = std::env::var("MD_BENCH_OUT").ok().filter(|dir| !dir.is_empty());
  let arena_pool = ArenaPool::new();
  // MD_BENCH_PUBLIC=1 formats through the public `format_text`, the way a crate depending on this one does
  let use_public = std::env::var("MD_BENCH_PUBLIC").is_ok_and(|value| value == "1");
  let mut changed = 0;
  let start = Instant::now();
  for i in 0..iterations {
    changed = 0;
    for (path, file) in paths.iter().zip(&files) {
      let result = if use_public {
        crate::format_text(file, &config, |_, _, _| Ok(None))
      } else {
        format_text_with_arena_pool(file, &config, Some(&arena_pool), |_, _, _| Ok(None))
      };
      if matches!(result, Ok(Some(_))) {
        changed += 1;
      }
      if let (0, Some(out_dir)) = (i, &out_dir) {
        std::fs::create_dir_all(out_dir).unwrap();
        let error;
        let text = match &result {
          Ok(Some(text)) => text.as_str(),
          Ok(None) => file.as_str(),
          Err(err) => {
            error = format!("error: {err}");
            error.as_str()
          }
        };
        std::fs::write(std::path::Path::new(out_dir).join(path.file_name().unwrap()), text).unwrap();
      }
    }
  }
  let per_iteration = start.elapsed() / iterations as u32;
  println!(
    "{} files, {:.2} MB, textWrap={}: {:?} per iteration ({:.1} MB/s), {} changed",
    files.len(),
    total_bytes as f64 / 1_000_000.0,
    text_wrap,
    per_iteration,
    (total_bytes as f64 / 1_000_000.0) / per_iteration.as_secs_f64(),
    changed
  );
}
