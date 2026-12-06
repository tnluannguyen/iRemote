# Multi-stage ARM64/AMD64 hardened image for iremote-id
FROM rust:1-bookworm AS builder

WORKDIR /src
COPY Cargo.toml ./
COPY crates/iremote-proto ./crates/iremote-proto
COPY server/iremote-id ./server/iremote-id

# Build only the iremote-id server binary (avoid pulling desktop/client crates into the VPS build)
RUN printf '[workspace]\nresolver = "2"\nmembers = ["crates/iremote-proto", "server/iremote-id"]\n' > Cargo.workspace.tmp \
    && sed -n '/^\[workspace\.package\]/,$p' Cargo.toml >> Cargo.workspace.tmp \
    && mv Cargo.workspace.tmp Cargo.toml \
    && cargo build --release --package iremote-id

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/iremote-id /usr/local/bin/iremote-id
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/iremote-id"]
CMD ["serve"]
