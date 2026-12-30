SHELL := /usr/bin/env bash
PREFIX ?= $(HOME)/.local
TARGET_DIR := $(if $(CARGO_TARGET_DIR),$(CARGO_TARGET_DIR),target)
ALL_SCRIPTS := scripts/require-docker.sh scripts/docker-entry.sh test/lib/harness.sh test/test_symphony.sh test/test_multi_concert.sh test/test_ejection_holds.sh test/test_repo_scope_and_claims.sh test/test_resource_admission.sh test/test_record_review.sh test/test_train_limits.sh test/test_check_gate.sh test/test_mark_landed_review_gate.sh test/test_wave_boundary.sh test/test_claim_issue_selector.sh test/test_events.sh
ENTRY_SCRIPTS := scripts/require-docker.sh scripts/docker-entry.sh test/test_symphony.sh test/test_multi_concert.sh test/test_ejection_holds.sh test/test_repo_scope_and_claims.sh test/test_resource_admission.sh test/test_record_review.sh test/test_train_limits.sh test/test_check_gate.sh test/test_mark_landed_review_gate.sh test/test_wave_boundary.sh test/test_claim_issue_selector.sh test/test_events.sh

.PHONY: lint lint-container rust-lint-container test test-container rust-test-container test-docker test-repeat install install-bin install-skill uninstall

lint:
	python3 scripts/docker-run.py make lint-container

lint-container:
	node scripts/require-docker.mjs
	bash -n $(ALL_SCRIPTS)
	shellcheck --severity=style --check-sourced $(ENTRY_SCRIPTS)
	$(MAKE) rust-lint-container

rust-lint-container:
	node scripts/require-docker.mjs
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --offline --locked -- -D warnings

test test-docker:
	python3 scripts/docker-run.py make test-container

test-container:
	node scripts/require-docker.mjs
	python3 test/docker-boundary.py
	cargo build --offline --locked --bin git-symphony
	ln -sf git-symphony "$(TARGET_DIR)/debug/symphony"
	$(MAKE) rust-test-container
	bash test/test_symphony.sh
	bash test/test_events.sh
	bash test/test_multi_concert.sh
	bash test/test_ejection_holds.sh
	bash test/test_repo_scope_and_claims.sh
	bash test/test_resource_admission.sh
	bash test/test_record_review.sh
	bash test/test_train_limits.sh
	bash test/test_check_gate.sh
	bash test/test_mark_landed_review_gate.sh
	bash test/test_wave_boundary.sh
	bash test/test_claim_issue_selector.sh

rust-test-container:
	node scripts/require-docker.mjs
	cargo test --workspace --offline --locked

test-repeat:
	python3 scripts/docker-run.py bash -ec 'for i in 1 2 3; do printf "=== Repeat %d/3 ===\n" "$$i"; make test-container; done'

install: install-bin
	@if command -v sync-agents >/dev/null 2>&1; then \
		$(MAKE) install-skill; \
	else \
		echo "warning: sync-agents not found on PATH; skipping skill install (copy skills/symphony to your agent skills directory manually)" >&2; \
	fi

install-bin:
	cargo build --release --offline --locked --bin git-symphony
	mkdir -p "$(PREFIX)/bin"
	install -m 0755 "$(TARGET_DIR)/release/git-symphony" "$(PREFIX)/bin/git-symphony"
	ln -sf git-symphony "$(PREFIX)/bin/symphony"

install-skill:
	command -v sync-agents >/dev/null 2>&1 || { echo "sync-agents not found on PATH; copy skills/symphony to your agent skills directory manually" >&2; exit 1; }
	sync-agents --force-skill --skill "$(CURDIR)/skills/symphony"

uninstall:
	rm -f "$(PREFIX)/bin/git-symphony" "$(PREFIX)/bin/symphony"
	rm -rf "$(PREFIX)/lib/symphony"
