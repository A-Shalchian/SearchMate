use searchmate_core::{index::default_roots, search, Index};
use std::time::Instant;

fn main() {
    let roots = default_roots();
    println!("roots: {roots:?}");
    let idx = Index::build(&roots);
    println!("indexed {} entries in {:?}", idx.entries.len(), idx.build_time);

    let queries = ["read", "package json", "png", "main", "screenshot", "rs", "qzx", "invoice 2024", "src"];
    for q in queries {
        let mut times = Vec::with_capacity(200);
        let mut n = 0;
        for _ in 0..200 {
            let t = Instant::now();
            n = search(&idx, q, 100).len();
            times.push(t.elapsed().as_micros());
        }
        times.sort_unstable();
        println!("{q:>14}: {n:>3} hits  median {:>6} us  p99 {:>6} us", times[100], times[197]);
    }
}
