#[path = "../tests/common/mod.rs"]
mod common;

use criterion::{Criterion, criterion_group, criterion_main};

fn discovery(c: &mut Criterion) {
    for name in ["atmos", "mattpocock", "cloudflare", "hashicorp"] {
        let fixture = common::load(name);
        c.bench_function(&format!("group {name}"), |b| {
            b.iter(|| scil_core::index::build(&fixture.repo, &fixture.tree, &fixture.files))
        });
    }
}

criterion_group!(benches, discovery);
criterion_main!(benches);
