.PHONY: install dev build test typecheck lint fmt format-check check clean

install:
	cargo fetch --locked

dev:
	cargo run --locked --bin code-review-graph -- --help

build:
	CRG_FULL_GRAMMARS=1 cargo build --workspace --release --locked --bins $(if $(FEATURES),--features "$(FEATURES)")

.PHONY: native-archive
ARCHIVE ?= code-review-graph-native.tar.gz
native-archive: build
	tar -czf "$(ARCHIVE)" -C "$(TARGET_DIR)/release" code-review-graph crg-daemon crg-render-pr-comment \
	  -C "$(CURDIR)/rust" LICENSE assets/visualization/D3-LICENSE grammar-pack/LICENSE grammar-pack/UPSTREAM.md \
	  vendor/numpy/LICENSE vendor/tree-sitter-bibtex/LICENSE vendor/tree-sitter-embedded-template/LICENSE

test:
	cargo test --workspace --locked

typecheck:
	cargo check --workspace --locked --all-targets

fmt:
	cargo fmt --all

format-check:
	cargo fmt --all -- --check

lint: format-check
	cargo clippy --workspace --locked --all-targets --all-features -- -D warnings -D clippy::allow_attributes_without_reason

.PHONY: lint-js-tools static-checks lint-all
lint-js-tools:
	npm install --ignore-scripts --no-save --no-package-lock \
	  eslint@10.17.0 typescript-eslint@8.79.0 typescript@6.0.3 \
	  @eslint-community/eslint-plugin-eslint-comments@4.8.1 oxlint@1.100.0 @types/node@26.6.12 \
	  @types/d3@7.4.3

static-checks:
	bash .github/static-checks.sh

lint-all: lint static-checks
	npm run lint --prefix code-review-graph-vscode
	deslop-please --lang rust --all-features --ignore tangle,field-leak,shallow-module,wide-directory,long-file,time-in-test

check: lint typecheck test

clean:
	cargo clean

.PHONY: architecture
architecture:
	deslop-please --all-features

.PHONY: grammar-pack-parity
grammar-pack-parity:
	CRG_FULL_GRAMMARS=0 cargo build --locked --bin code-review-graph
	mkdir -p "$(PARITY_REPORT_DIR)"
	cp "$(TARGET_DIR)/debug/code-review-graph" "$(PARITY_REPORT_DIR)/code-review-graph-compact"
	CRG_FULL_GRAMMARS=1 cargo test --locked --lib full_grammar_inventory_matches_the_pinned_python_pack
	CRG_FULL_GRAMMARS=1 cargo build --locked --bin code-review-graph
	"$(PYTHON)" -B rust/tests/full_grammar_parity.py --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --compact-binary "$(PARITY_REPORT_DIR)/code-review-graph-compact"

REFERENCE ?= ../crg-reference
PYTHON ?= $(abspath $(REFERENCE)/.venv/bin/python)
TARGET_DIR := $(abspath $(if $(CARGO_TARGET_DIR),$(CARGO_TARGET_DIR),target))
PARITY_REPORT_DIR ?= $(TARGET_DIR)/parity

.PHONY: parity graph-parity public-parity fixture-parity upstream-surface cutover

PARITY_CASES := cfamily_parity java_parity java_events_parity rescript_modules_parity \
  java_aop_parity resolver_counts_parity php_parity lua_parity \
  extended_languages_parity powershell_parity vbnet_parity robot_parity \
  solidity_parity csharp_parity go_parity differential \
  mcp_stdio build_tool_parity submodule_parity unversioned_parity \
  source_fixture_parity language_resolution_parity symbol_identity_parity sql_parity hcl_parity standalone_parity \
  forget_parity ruby_parity rename_parity eval_parity \
  eval_runner_parity eval_fidelity_parity eval_retrieval_parity embedding_parity \
  parser_settings_parity impact_engines_parity timeout_parity watch_settings_parity \
  manifest_parity install_discovery_parity \
  installer_parity uninstall_parity bindings_parity client_assets_parity \
  install_options_parity hooks_parity http_parity update_parity \
  rust_scoped_parity rust_identity_parity worktree_parity doctor_parity watch_parity \
  follow_symlinks_parity rust_project_parity language_coverage_parity custom_grammar_parity visualize_parity \
  history_parity config_parity query_parity detect_parity review_limits_parity package_review_parity \
  postprocess_parity search_parity import_cycles_parity duplicate_methods_parity
PROOF_CASES := cfamily_parity java_parity php_parity lua_parity \
  extended_languages_parity powershell_parity vbnet_parity robot_parity \
  solidity_parity csharp_parity go_parity

PARITY_TARGETS := $(addprefix compare-,$(PARITY_CASES))
NATIVE_CLI := $(TARGET_DIR)/debug/code-review-graph
PROOF_CLI := $(TARGET_DIR)/debug/code-review-graph-rs
REFERENCE_ARGS = --upstream "$(REFERENCE)" --binary "$(NATIVE_CLI)"

.PHONY: $(PARITY_TARGETS)
parity: $(PARITY_TARGETS)

$(PARITY_TARGETS): parity-binary
$(addprefix compare-,$(PROOF_CASES)): EXTRA_ARGS = --proof-binary "$(PROOF_CLI)"
compare-visualize_parity: EXTRA_ARGS = --serve
compare-symbol_identity_parity: EXTRA_ARGS = --report "$(PARITY_REPORT_DIR)/symbol-identity.json"

$(filter-out compare-differential compare-mcp_stdio,$(PARITY_TARGETS)): compare-%:
	"$(PYTHON)" -B rust/tests/$*.py $(REFERENCE_ARGS) $(EXTRA_ARGS)

compare-differential:
	"$(PYTHON)" -B rust/tests/differential.py --upstream "$(REFERENCE)" --binary "$(PROOF_CLI)" --whole-package

compare-mcp_stdio:
	"$(PYTHON)" -B rust/tests/mcp_stdio.py "$(PROOF_CLI)"

released-contract upstream-surface public-parity graph-parity fixture-parity rust-parity: parity-binary

.PHONY: parity-binary
parity-binary:
	cargo build --workspace --locked --bins
	mkdir -p "$(PARITY_REPORT_DIR)"

public-parity:
	"$(PYTHON)" -B rust/tests/public_parity.py --cutover --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --report "$(PARITY_REPORT_DIR)/public.json"

graph-parity:
	"$(PYTHON)" -B rust/tests/canonical_parity.py --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --report "$(PARITY_REPORT_DIR)/graph.json"

.PHONY: rust-parity
rust-parity:
	"$(PYTHON)" -B rust/tests/canonical_parity.py --rust-tree rust --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --report "$(PARITY_REPORT_DIR)/rust-source.json"

fixture-parity:
	"$(PYTHON)" -B rust/tests/canonical_parity.py --fixtures --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --report "$(PARITY_REPORT_DIR)/fixtures.json"

upstream-surface:
	"$(PYTHON)" -B rust/tests/upstream_surface.py --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --report "$(PARITY_REPORT_DIR)/upstream-surface.json"

.PHONY: released-contract
released-contract:
	"$(PYTHON)" -B rust/tests/released_cli_contract.py --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --report "$(PARITY_REPORT_DIR)/released-cli.json"

NATIVE_CASES := native_review native_frontend native_receivers native_languages
NATIVE_TARGETS := $(addprefix compare-,$(NATIVE_CASES))
.PHONY: native-regressions $(NATIVE_TARGETS)
native-regressions: $(NATIVE_TARGETS)

$(NATIVE_TARGETS): compare-%: parity-binary
	"$(PYTHON)" -B rust/tests/$*.py --binary "$(NATIVE_CLI)"

cutover:
	$(MAKE) -k native-regressions parity action-render-parity public-parity graph-parity fixture-parity rust-parity upstream-surface released-contract

.PHONY: svg-parity
SVG_TARGET_DIR ?= $(TARGET_DIR)/svg
svg-parity:
	cargo build --target-dir "$(SVG_TARGET_DIR)" --locked --features svg --bin code-review-graph
	"$(PYTHON)" -B rust/tests/svg_parity.py --upstream "$(REFERENCE)" --binary "$(SVG_TARGET_DIR)/debug/code-review-graph" $(if $(SVG_REFERENCE_PACKAGES),--renderer-path "$(SVG_REFERENCE_PACKAGES)")

.PHONY: upgrade-parity
UPGRADE_WHEELS ?= $(TARGET_DIR)/upgrade-wheels
upgrade-parity: parity-binary
	"$(PYTHON)" -B rust/tests/upgrade_parity.py --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/code-review-graph" --wheels "$(UPGRADE_WHEELS)"

.PHONY: google-embedding-parity
GOOGLE_TARGET_DIR ?= $(TARGET_DIR)/google-embeddings
google-embedding-parity:
	cargo build --target-dir "$(GOOGLE_TARGET_DIR)" --locked --features google-embeddings --bin code-review-graph
	"$(PYTHON)" -B rust/tests/google_embedding_parity.py --upstream "$(REFERENCE)" --binary "$(GOOGLE_TARGET_DIR)/debug/code-review-graph" $(if $(GOOGLE_REFERENCE_PACKAGES),--sdk-path "$(GOOGLE_REFERENCE_PACKAGES)")

.PHONY: minimax-parity
minimax-parity:
	"$(PYTHON)" -B rust/tests/minimax_parity.py --upstream "$(REFERENCE)"

.PHONY: tokenizer-parity
tokenizer-parity: parity-binary
	cp "$(TARGET_DIR)/debug/code-review-graph" "$(PARITY_REPORT_DIR)/code-review-graph-default"
	cargo build --locked --features tokenizer --bin code-review-graph
	"$(PYTHON)" -B rust/tests/update_parity.py --upstream "$(REFERENCE)" --binary "$(PARITY_REPORT_DIR)/code-review-graph-default" --tokenizer-binary "$(TARGET_DIR)/debug/code-review-graph" $(if $(TOKENIZER_REFERENCE_PACKAGES),--tokenizer-pythonpath "$(TOKENIZER_REFERENCE_PACKAGES)") $(if $(TOKENIZER_VOCABULARY),--tokenizer-vocabulary "$(TOKENIZER_VOCABULARY)")

.PHONY: enrichment-parity
PYREFLY ?= $(shell command -v pyrefly)
enrichment-parity: parity-binary
	"$(PYTHON)" -B rust/tests/enrichment_parity.py $(REFERENCE_ARGS) --analyzer "$(PYREFLY)" $(if $(ENRICHMENT_REFERENCE_PACKAGES),--reference-packages "$(ENRICHMENT_REFERENCE_PACKAGES)")

.PHONY: local-embedding-parity
LOCAL_EMBEDDING_TARGET_DIR ?= $(TARGET_DIR)/local-embeddings
local-embedding-parity:
	cargo build --target-dir "$(LOCAL_EMBEDDING_TARGET_DIR)" --locked --features local-embeddings --bin code-review-graph
	"$(PYTHON)" -B rust/tests/local_embedding_parity.py --upstream "$(REFERENCE)" --binary "$(LOCAL_EMBEDDING_TARGET_DIR)/debug/code-review-graph" $(if $(LOCAL_EMBEDDING_MODEL_DIR),--model-dir "$(LOCAL_EMBEDDING_MODEL_DIR)")

.PHONY: leiden-parity svn-parity
leiden-parity:
	cargo build --locked --features leiden --bin code-review-graph
	"$(PYTHON)" -B rust/tests/leiden_parity.py $(REFERENCE_ARGS)

svn-parity: parity-binary
	"$(PYTHON)" -B rust/tests/svn_parity.py $(REFERENCE_ARGS)


.PHONY: action-render-parity
action-render-parity: parity-binary
	"$(PYTHON)" -B rust/tests/action_render_parity.py --upstream "$(REFERENCE)" --binary "$(TARGET_DIR)/debug/crg-render-pr-comment"
	"$(PYTHON)" -B rust/tests/action_pipeline_parity.py $(REFERENCE_ARGS) --renderer "$(TARGET_DIR)/debug/crg-render-pr-comment"
