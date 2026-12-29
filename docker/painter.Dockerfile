# syntax=docker/dockerfile:1

FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=astor-painter,target=/src/target \
    cargo build --release --locked --jobs 4 -p astor-painter \
    && install -D -t /out target/release/astor-painter

# --- Only what paints on a graphics card, out of everything in CUDA. ---
FROM ghcr.io/leejet/stable-diffusion.cpp@sha256:9e03f801d3a8f2e0953a95d026aa9c6f9d8407ecefeb6754a5e2ddb934f2d0c5 AS engine
RUN mkdir /out && cd /sd.cpp/bin \
    && cp -L sd-cli libstable-diffusion.so libggml.so.1 libggml-base.so.1 libggml-cuda.so libggml-cpu-*.so /out \
    && ldd libggml-cuda.so | grep -oE '/[^ ]*(libcu(dart|blas|blasLt)|libnccl|libgomp)\.so[^ ]*' | xargs -I{} cp -L {} /out

FROM gcr.io/distroless/cc-debian13:nonroot AS painter
COPY --from=engine /out /opt/painter
COPY --from=build /out/astor-painter /usr/local/bin/
# The engine also looks for its parts where it starts, which has to be readable.
WORKDIR /
ENV LISTEN=0.0.0.0:8080 MODELS=/models/painter SD_CLI=/opt/painter/sd-cli
EXPOSE 8080
HEALTHCHECK --interval=1m --timeout=3s --start-period=1m --start-interval=1s CMD ["astor-painter", "health"]
ENTRYPOINT ["astor-painter"]
