.PHONY: check check-full perf soak fidelity-report fmt build bench app dist doc

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

# Everything: fast set plus #[ignore = "slow: ..."] tests, in release. Run before finishing a DSP task.
# Strict timing tests (`perf_*`, #[ignore = "perf: ..."]) are left to `make perf`.
check-full:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace --release -- --include-ignored --skip perf_

# Regenerate docs/fidelity-report.md (X062): every block and FX type measured against its oracle
# (X007 reference curves, parameter specs, model contracts), full grids, release build. The sampled
# variant (`fidelity_all_sampled`) runs inside `make check`. Hardware kit: tools/verify-hardware/.
fidelity-report:
	X32_FIDELITY_REPORT=$(CURDIR)/docs/fidelity-report.md cargo test -p x32-blocks --release --test fidelity_all -- --ignored fidelity_all_full --nocapture

# Strict perf suite (X064): the release test set with X32_PERF=1 (exact FX CPU budgets and other
# timing assertions) plus the `perf_*` tests (scheduler deadline p99). Needs an idle machine.
perf:
	X32_PERF=1 cargo test --workspace --release -- --include-ignored

# X061 soak test (docs/soak.md): MINUTES=480 for the full 8 h
soak:
	tools/soak/soak.sh $(or $(MINUTES),20)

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
	cargo build --release -p x32-sim -p x32-render -p x32-diff
	apps/X32SimMenu/build.sh
	cd apps/X32SimMenu && swift test
	apps/X32SimMenu/smoke.sh

# Rustdoc with warnings as errors (X063; also a CI step). Evidence markers in doc comments are
# written \[I], \[H], ... so rustdoc does not read them as links.
doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace

# Release bundle dist/X32Simulator-<version>/ (X063): release binaries, ad-hoc signed driver, menu
# app with the tools inside, install/uninstall scripts, docs. Never runs sudo or installs anything.
dist:
	tools/dist/dist.sh
