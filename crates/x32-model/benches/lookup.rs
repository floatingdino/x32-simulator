use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use x32_model::{ParamStore, Schema, StackStr, Value};

fn bench(c: &mut Criterion) {
    let st = ParamStore::new();
    let s = Schema::get();
    let fdr = s.lookup_param("/ch/17/mix/fader").unwrap();
    let node = s.lookup_node("/ch/17/eq/3").unwrap();
    c.bench_function("lookup param /ch/17/mix/fader", |b| {
        b.iter(|| s.lookup(black_box("/ch/17/mix/fader")))
    });
    c.bench_function("lookup param /fx/3/par/42", |b| {
        b.iter(|| s.lookup(black_box("/fx/3/par/42")))
    });
    c.bench_function("lookup node /ch/17/mix/05", |b| {
        b.iter(|| s.lookup(black_box("/ch/17/mix/05")))
    });
    c.bench_function("lookup miss /ch/17/mix/xyz", |b| {
        b.iter(|| s.lookup(black_box("/ch/17/mix/xyz")))
    });
    c.bench_function("get", |b| b.iter(|| st.get(black_box(fdr))));
    let mut v = 0.0f32;
    c.bench_function("set float (changed)", |b| {
        b.iter(|| {
            v = if v > -50.0 { v - 1.0 } else { 0.0 };
            st.set(black_box(fdr), Value::Float(v), 0)
        })
    });
    let mut buf = StackStr::<256>::new();
    c.bench_function("format node line /ch/17/eq/3", |b| {
        b.iter(|| {
            buf.clear();
            st.format_node_line(black_box(node), &mut buf)
        })
    });
    c.bench_function("apply line /ch/17/eq/3", |b| {
        b.iter(|| st.apply_line(black_box("/ch/17/eq/3 PEQ 4k52 +3.25 1.6"), 0))
    });
    c.bench_function("schema+store init (ParamStore::new)", |b| {
        b.iter(|| black_box(ParamStore::new()))
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
