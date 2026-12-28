# syntax=docker/dockerfile:1

FROM rust:1.100.1-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ make && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# Tuned for this computer's processor, since the image is built where it runs:
# the voice is several times slower without it. Few jobs, to spare the memory.
ENV RUSTFLAGS="-C target-cpu=native"
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=astor-speech,target=/src/target \
    cargo build --release --locked --jobs 4 -p astor-speech \
    && install -D -t /out target/release/astor-speech

# --- Everything on the processor. The models come from outside: see scripts/models. ---
FROM gcr.io/distroless/cc-debian13:nonroot AS light
COPY --from=build /out/astor-speech /usr/local/bin/
ENV LISTEN=0.0.0.0:8080 MODELS=/models
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s CMD ["astor-speech", "health"]
ENTRYPOINT ["astor-speech"]

# --- Only what the voices for a graphics card need, out of everything in CUDA. ---
FROM ghcr.io/serveurpersocom/qwentts.cpp@sha256:e9e70891bd166e466bf615771cc42d01bb9e0c65e949d5469b2194dcd1c6df79 AS qwen
RUN mkdir /out && cp -L /app/tts-server /app/qwen-codec /app/libggml.so.1 /app/libggml-base.so.1 /app/libggml-cuda.so /app/libggml-cpu-*.so /out \
    && ldd /app/libggml-cuda.so | grep -oE '/[^ ]*(libcu(dart|blas|blasLt)|libnccl|libgomp)\.so[^ ]*' | xargs -I{} cp -L {} /out

FROM light AS lifelike
COPY --from=qwen /out /opt/qwen
ENV QWEN_SERVER=/opt/qwen/tts-server
