//! Prototype: what do parsing and scoping real bundles with oxc cost?
//!
//! probe DIR [threads] [keep|drop] [nodes|nonodes]
//!
//! `keep` holds every script's tree until the end, as resolving values
//! across modules would; `drop` frees each one once it is read.
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;

fn scripts(dir: &Path, out: &mut Vec<PathBuf>) {
    if dir.is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            scripts(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == "js" || e == "mjs" || e == "cjs")
        {
            out.push(path);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let threads: usize = args.get(2).map_or(1, |s| s.parse().expect("threads"));
    let keep = args.get(3).is_none_or(|s| s == "keep");
    let nodes = args.get(4).is_none_or(|s| s == "nodes");
    let mut paths = Vec::new();
    scripts(Path::new(&args[1]), &mut paths);
    paths.sort();
    let sources: Vec<String> = paths
        .iter()
        .map(|p| String::from_utf8_lossy(&std::fs::read(p).expect("read")).into_owned())
        .collect();
    let bytes: usize = sources.iter().map(String::len).sum();

    let start = Instant::now();
    let count = || AtomicUsize::new(0);
    let (next, arena, symbols, references, failed, diagnosed) =
        (count(), count(), count(), count(), count(), count());
    std::thread::scope(|s| {
        for _ in 0..threads {
            let stack = std::env::var("STACK_MB").map_or(2, |v| v.parse().expect("mb")) << 20;
            let _ = std::thread::Builder::new()
                .stack_size(stack)
                .spawn_scoped(s, || {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(source) = sources.get(i) else { break };
                        let allocator = Box::new(Allocator::default());
                        let parsed =
                            Parser::new(&allocator, source, SourceType::unambiguous()).parse();
                        if parsed.fatal_error {
                            failed.fetch_add(1, Ordering::Relaxed);
                            eprintln!("fatal: {}", paths[i].display());
                        }
                        diagnosed.fetch_add(
                            usize::from(!parsed.diagnostics.is_empty()),
                            Ordering::Relaxed,
                        );
                        let program = allocator.alloc(parsed.program);
                        let built = SemanticBuilder::new()
                            .with_build_nodes(nodes)
                            .build(program);
                        symbols
                            .fetch_add(built.semantic.scoping().symbols_len(), Ordering::Relaxed);
                        references.fetch_add(
                            built.semantic.scoping().references_len(),
                            Ordering::Relaxed,
                        );
                        arena.fetch_add(allocator.used_bytes(), Ordering::Relaxed);
                        if keep {
                            std::mem::forget(built);
                            std::mem::forget(allocator);
                        }
                    }
                });
        }
    });
    println!(
        "{} scripts, {:.1} MB, {:?}; tree {} MB, {} symbols, {} references, {} fatal, {} with diagnostics",
        sources.len(),
        bytes as f64 / 1e6,
        start.elapsed(),
        arena.into_inner() / 1_000_000,
        symbols.into_inner(),
        references.into_inner(),
        failed.into_inner(),
        diagnosed.into_inner(),
    );
}
