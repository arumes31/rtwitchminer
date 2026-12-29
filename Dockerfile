# syntax=docker/dockerfile:1
FROM rust:1.100-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock config.example.toml ./
COPY src src
COPY assets assets
RUN cargo build --release --locked && mkdir -p /out/data && cp target/release/rtwitchminer /out/

FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
LABEL org.opencontainers.image.source="https://github.com/arumes31/rtwitchminer" \
      org.opencontainers.image.description="Watches Twitch streams and collects channel points" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"
COPY --from=build /out/rtwitchminer /usr/local/bin/rtwitchminer
COPY --from=build --chown=65532:65532 /out/data /data
WORKDIR /data
EXPOSE 5000
ENTRYPOINT ["/usr/local/bin/rtwitchminer"]
CMD ["/data/config.toml"]
