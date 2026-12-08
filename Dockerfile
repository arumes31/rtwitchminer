# syntax=docker/dockerfile:1
FROM rust:1.100-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock config.example.toml ./
COPY src src
COPY assets assets
RUN cargo build --release --locked && mkdir -p /out/data && cp target/release/rtwitchminer /out/

FROM gcr.io/distroless/static-debian12:nonroot
LABEL org.opencontainers.image.source="https://github.com/arumes31/rtwitchminer" \
      org.opencontainers.image.description="Watches Twitch streams and collects channel points" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"
COPY --from=build /out/rtwitchminer /usr/local/bin/rtwitchminer
COPY --from=build --chown=65532:65532 /out/data /data
WORKDIR /data
EXPOSE 5000
ENTRYPOINT ["/usr/local/bin/rtwitchminer"]
CMD ["/data/config.toml"]
