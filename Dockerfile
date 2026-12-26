FROM rust:1-slim-trixie AS build
WORKDIR /app

# Build the dependencies on their own, so this only happens again if they change
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && touch src/lib.rs \
    && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked

COPY data/peaks.csv data/swissalti3d.txt data/swissimage.txt data/
COPY src src
RUN touch src/lib.rs src/main.rs && cargo build --release --locked

FROM debian:trixie-slim
COPY --from=build /app/target/release/swiss_mountains_rs /usr/local/bin/
# everything is stored here: downloaded data, files for the cards, and decks
VOLUME /data
WORKDIR /data
ENTRYPOINT ["swiss_mountains_rs"]
CMD ["--help"]
