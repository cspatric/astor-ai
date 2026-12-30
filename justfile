set positional-arguments

compose := "docker compose"
compose_cloud := "docker compose -f compose.yaml -f compose.cloud.yaml"
compose_gpu := "docker compose -f compose.yaml -f compose.gpu.yaml"
compose_painter := "docker compose -f compose.yaml -f compose.gpu.yaml -f compose.painter.yaml"
test_db := "astor-test-db"

export DATABASE_URL := env("DATABASE_URL", "postgres://astor@127.0.0.1:55433/astor")

# Show what can be done
default:
    @just --list --unsorted

# Write the settings to .env. The agent may read and write in FOLDER
setup FOLDER:
    @scripts/setup "$1"

# Download what Astor listens and speaks with. --languages to understand 16 more languages, --guard for the model that judges what is said, --reranker for the one that refines searches, --lifelike and --omnivoice for the voices that need a graphics card, --painter for pictures
models *OPTIONS:
    @scripts/models "$@"

# Build and start everything
up:
    {{compose}} up --build --detach --wait

# The same, with the lifelike voices on an NVIDIA card
up-gpu:
    {{compose_gpu}} up --build --detach --wait

# The same, with somebody who paints on that card too
up-painter:
    {{compose_painter}} up --build --detach --wait

# The same, with the models of the providers in .env. What they read leaves this computer
up-cloud:
    {{compose_cloud}} up --build --detach --wait

# Stop everything. Conversations and memories stay
down:
    {{compose}} down --remove-orphans

logs *SERVICES:
    {{compose}} logs --follow --tail 100 "$@"

# Make a lifelike voice from a recording of somebody who agreed to it
voice ID NAME LOCALE RECORDING TEXT:
    @scripts/add-voice "$@"

# Start a Postgres for the tests, kept in memory
db:
    docker run --detach --rm --name {{test_db}} --publish 127.0.0.1:55433:5432 --tmpfs /var/lib/postgresql \
        --env POSTGRES_USER=astor --env POSTGRES_HOST_AUTH_METHOD=trust --health-cmd "pg_isready -U astor -h 127.0.0.1" \
        --health-interval 1s postgres:18-alpine -c fsync=off -c max_connections=300

# Check everything, as CI does
check: && deny
    cargo fmt --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items --locked

# Check the licenses, and which crate may use what
deny:
    cargo deny --workspace check

test *OPTIONS:
    cargo test --workspace "$@"

# See whether the guardrails leave ordinary messages alone
eval-guard:
    cargo test --package astor-api --test live_guardrails -- --ignored --nocapture

# Give the models real tasks on real files
eval *OPTIONS:
    @python3 evals/run.py "$@"
