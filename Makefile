.PHONY: check check-full fmt build bench

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

# Everything: fast set plus #[ignore = "slow: ..."] tests, in release. Run before finishing a DSP task.
check-full:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace --release -- --include-ignored

fmt:
	cargo fmt --all

build:
	cargo build --release --workspace

bench:
	cargo bench -p x32-dsp
	cargo bench -p x32-blocks
	cargo bench -p x32-model
	cargo bench -p x32-engine
