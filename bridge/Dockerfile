# PeetMail's chat bridge (docs/CHAT-BRIDGE.md). Build from the repository root:
#   docker build -f bridge/Dockerfile -t peetmail-bridge .
# The first build takes a quarter of an hour, for Signal's own library. How to run it:
# server/README.md → A chat bridge.

# The program that talks to Signal. It's under the AGPL (signal-helper/LICENSE), and its source
# is in the same repository. This part is the same as signal-helper/Containerfile: a test checks.
FROM docker.io/library/rust:1-bookworm@sha256:2c873f08f668851095c2df73442a1a3097ba696d5a3ad46b05b52b69cf6b2e19 AS signal
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
    clang libclang-dev cmake ninja-build protobuf-compiler libprotobuf-dev nasm \
    g++-mingw-w64-x86-64-posix gcc-mingw-w64-x86-64-posix libz-mingw-w64-dev zlib1g-dev >/dev/null \
 && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL https://go.dev/dl/go1.27.5.linux-amd64.tar.gz -o /tmp/go.tar.gz \
 && echo "174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91  /tmp/go.tar.gz" | sha256sum -c - \
 && tar xzf /tmp/go.tar.gz -C /usr/local && rm /tmp/go.tar.gz
ENV PATH=/usr/local/go/bin:$PATH
WORKDIR /src
COPY signal-helper/ .
RUN JOBS=$(nproc) sh inside.sh linux && rm -rf /cache

FROM docker.io/library/rust:1-bookworm@sha256:2c873f08f668851095c2df73442a1a3097ba696d5a3ad46b05b52b69cf6b2e19 AS bridge
WORKDIR /src
COPY bridge/ .
RUN cargo build --release --locked --bin peetmail-bridge \
 && cargo build --release --locked -p peetmail-whatsapp --features cipher

FROM docker.io/library/debian:bookworm-slim
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates libstdc++6 zlib1g >/dev/null \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir /data && chown 1000:1000 /data
COPY --from=signal /src/out/peetmail-signal-x86_64-unknown-linux-gnu /usr/local/bin/peetmail-signal
COPY --from=signal /src/LICENSE /usr/local/share/doc/peetmail-signal/LICENSE
COPY --from=bridge /src/target/release/peetmail-bridge /src/target/release/peetmail-whatsapp /usr/local/bin/
# Both helpers start here, and encrypt what they keep, before anybody has to rely on it.
RUN peetmail-signal --check && peetmail-whatsapp --check
# A file of 105 MB is in memory a few times over, and the container has a limit.
ENV GOMEMLIMIT=500MiB
USER 1000:1000
VOLUME /data
CMD ["peetmail-bridge"]
