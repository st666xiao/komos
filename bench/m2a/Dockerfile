FROM rust:1-bookworm AS builder
WORKDIR /source
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --locked --release -p komga-scanner --example m2a_bench

FROM debian:bookworm-slim
COPY --from=builder /source/target/release/examples/m2a_bench /usr/local/bin/m2a_bench
COPY bench/m2a/run.sh /usr/local/bin/m2a-bench-run
ENTRYPOINT ["/bin/bash", "/usr/local/bin/m2a-bench-run"]
