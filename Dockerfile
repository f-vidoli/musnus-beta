# Build the server and bot.
FROM rust:1-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p musns-server && cargo build --release -p musns-bot

# Runtime: the server needs Python for script modules and a C toolchain only
# when a module builds at runtime; prebuilt modules are copied with the repo.
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates python3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/musns-server /usr/local/bin/musns-server
COPY --from=build /src/target/release/musns-bot /usr/local/bin/musns-bot
COPY data/modules /app/data/modules
COPY sdk /app/sdk
COPY custom /app/custom
VOLUME ["/app/data", "/app/custom"]
EXPOSE 8787
ENV MUSNS_ROOT=/app
ENTRYPOINT ["musns-server"]
CMD ["--root", "/app", "--addr", "0.0.0.0:8787"]