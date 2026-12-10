# syntax=docker/dockerfile:1
FROM rust:1.100-alpine@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS build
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
