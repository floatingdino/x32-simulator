.PHONY: check check-full fmt build bench app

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

# X32SimMenu menu-bar app (X054, macOS): release daemon + diff, the .app, its Swift tests and a
# headless smoke test (never shows UI). Not part of `make check`.
app:
	cargo build --release -p x32-sim -p x32-diff
	apps/X32SimMenu/build.sh
	cd apps/X32SimMenu && swift test
	apps/X32SimMenu/smoke.sh
