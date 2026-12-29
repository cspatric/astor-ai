# syntax=docker/dockerfile:1

# The brain, the hands, and the eyes come from one build, so they always speak the same protocol.
FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# Few jobs at a time, to spare the memory of a computer that is in use.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --jobs 4 -p astor-api -p astor-runner -p astor-browser \
    && install -D -t /out target/release/astor target/release/astor-runner target/release/astor-browser

# --- The brain: no shell, no tools, no access to the user's files. ---
FROM gcr.io/distroless/cc-debian13:nonroot AS astor
COPY --from=build /out/astor /usr/local/bin/
ENV LISTEN=0.0.0.0:8080
EXPOSE 8080
# Looks often only while it starts. Each look is a new process, and a computer at rest should rest.
HEALTHCHECK --interval=1m --timeout=3s --start-period=1m --start-interval=1s CMD ["astor", "health"]
ENTRYPOINT ["astor"]
CMD ["all"]

# --- The hands: the tools a coding agent needs, and nothing of the brain's. ---
FROM debian:trixie-slim AS runner
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        bash ca-certificates curl diffutils file g++ gcc git jq less libc6-dev make patch procps \
        python3 python3-pip python3-venv ripgrep unzip zip \
    && rm -rf /var/lib/apt/lists/*
COPY --from=node:24-trixie-slim /usr/local/bin/node /usr/local/bin/
COPY --from=node:24-trixie-slim /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    # Models try this name first.
    && ln -s /usr/bin/python3 /usr/local/bin/python
# The same ids as the user outside, so files created here belong to them.
ARG UID=1000
ARG GID=1000
RUN groupadd --gid "$GID" --non-unique agent \
    && useradd --uid "$UID" --gid "$GID" --non-unique --create-home --shell /bin/bash agent
COPY --from=build /out/astor-runner /usr/local/bin/
USER agent
ENV HOME=/home/agent PIP_BREAK_SYSTEM_PACKAGES=1 PATH=/home/agent/.local/bin:/usr/local/bin:/usr/bin:/bin
HEALTHCHECK --interval=1m --timeout=3s --start-period=1m --start-interval=1s CMD ["astor-runner", "health"]
ENTRYPOINT ["astor-runner"]

# --- The eyes on the web: no shell either, and nothing worth stealing. ---
FROM gcr.io/distroless/cc-debian13:nonroot AS browser
COPY --from=build /out/astor-browser /usr/local/bin/
# A page made to hurt can take a hundred megabytes for a moment. With these, the
# allocator gives them back, instead of keeping some for each thread.
ENV MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072
HEALTHCHECK --interval=1m --timeout=3s --start-period=1m --start-interval=1s CMD ["astor-browser", "health"]
ENTRYPOINT ["astor-browser"]
