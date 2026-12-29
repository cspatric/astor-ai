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
# When the models leave, their memory leaves too, instead of staying with the
# allocator: 50 MB are left, and not 230.
ENV MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072
EXPOSE 8080
HEALTHCHECK --interval=1m --timeout=3s --start-period=1m --start-interval=1s CMD ["astor-speech", "health"]
ENTRYPOINT ["astor-speech"]

# --- Only what the voices for a graphics card need, out of everything in CUDA. ---
FROM ghcr.io/serveurpersocom/qwentts.cpp@sha256:e9e70891bd166e466bf615771cc42d01bb9e0c65e949d5469b2194dcd1c6df79 AS qwen
RUN mkdir /out && cp -L /app/tts-server /app/qwen-codec /app/libggml.so.1 /app/libggml-base.so.1 /app/libggml-cuda.so /app/libggml-cpu-*.so /out \
    && ldd /app/libggml-cuda.so | grep -oE '/[^ ]*(libcu(dart|blas|blasLt)|libnccl|libgomp)\.so[^ ]*' | xargs -I{} cp -L {} /out

# --- The program for the other voices. It shares the libraries of its sibling, above. ---
FROM rust:1.100.1-slim-trixie AS omnivoice
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ make patch && rm -rf /var/lib/apt/lists/*
ADD https://github.com/ServeurpersoCom/omnivoice.cpp.git#c86095415d1b5d7983f8892799e0992a9dbce5e9 /src
COPY docker/omnivoice.patch /
RUN patch -p1 -d /src < /omnivoice.patch \
    && cmake -S /src -B /build -DCMAKE_BUILD_TYPE=Release -DGGML_BACKEND_DL=ON -DGGML_CPU=OFF -DGGML_NATIVE=OFF \
    && cmake --build /build --parallel 4 --target tts-server omnivoice-codec \
    && install -D /build/tts-server /out/omnivoice-server && install -t /out /build/omnivoice-codec

FROM light AS lifelike
COPY --from=qwen /out /opt/lifelike
COPY --from=omnivoice /out /opt/lifelike
ENV QWEN_SERVER=/opt/lifelike/tts-server OMNIVOICE_SERVER=/opt/lifelike/omnivoice-server
