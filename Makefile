SHELL := /usr/bin/env bash
PREFIX ?= $(HOME)/.local
ALL_SCRIPTS := bin/git-symphony bin/symphony lib/symphony/common.sh lib/symphony/refs.sh lib/symphony/graph.sh lib/symphony/concert.sh lib/symphony/worker.sh lib/symphony/conductor.sh scripts/require-docker.sh scripts/docker-entry.sh test/lib/harness.sh test/test_symphony.sh test/test_multi_concert.sh test/test_ejection_holds.sh test/test_repo_scope_and_claims.sh test/test_resource_admission.sh
ENTRY_SCRIPTS := bin/git-symphony bin/symphony scripts/require-docker.sh scripts/docker-entry.sh test/test_symphony.sh test/test_multi_concert.sh test/test_ejection_holds.sh test/test_repo_scope_and_claims.sh test/test_resource_admission.sh

.PHONY: lint lint-container rust-lint-container test test-container rust-test-container test-docker test-repeat install uninstall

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
	$(MAKE) rust-test-container
	bash test/test_symphony.sh
	bash test/test_multi_concert.sh
	bash test/test_ejection_holds.sh
	bash test/test_repo_scope_and_claims.sh
	bash test/test_resource_admission.sh

rust-test-container:
	node scripts/require-docker.mjs
	cargo test --workspace --offline --locked

test-repeat:
	python3 scripts/docker-run.py bash -ec 'for i in 1 2 3; do printf "=== Repeat %d/3 ===\n" "$$i"; make test-container; done'

install:
	mkdir -p $(PREFIX)/bin $(PREFIX)/lib/symphony
	install -m 0755 bin/git-symphony $(PREFIX)/bin/git-symphony
	install -m 0755 bin/symphony $(PREFIX)/bin/symphony
	install -m 0644 lib/symphony/*.sh $(PREFIX)/lib/symphony/

uninstall:
	rm -f $(PREFIX)/bin/git-symphony $(PREFIX)/bin/symphony
	rm -rf $(PREFIX)/lib/symphony
