# Harness image: rust-anything + psql. The Rust build under test comes from the
# mounted repository (/work), see run-rust.sh.
FROM rust:1
ENV PATH=/usr/local/cargo/bin:$PATH
RUN apt-get update -qq && apt-get install -y -qq postgresql-client curl >/dev/null && rm -rf /var/lib/apt/lists/*
RUN cargo install --quiet --locked rust-anything --version 6.3.0
COPY run-rust.sh replay.sh reset.sh dump.sh seed.sql inputs.jsonl /harness/
RUN chmod +x /harness/*.sh
