.PHONY: test lint fmt dev image eval clean

## Run all workspace tests
test:
	cargo test --workspace

## Format check, clippy (deny warnings), cargo-deny
lint:
	cargo fmt --all --check
	cargo clippy --all-targets -- -D warnings
	cargo deny check

## Auto-format
fmt:
	cargo fmt --all

## Start the local dev stack (adapter + sample-items + mock-llm + dynamodb-local)
dev:
	docker compose -f dev/docker-compose.yml up --build

## Build the adapter image locally
image:
	docker build -t agent-backend-adapter:local .

## Eval cases against a running backend (needs the stack from `make dev`)
eval:
	cargo run -p agentctl -- eval --url http://localhost:8080 --cases examples/items-api/evals/cases

clean:
	cargo clean
	docker compose -f dev/docker-compose.yml down --volumes