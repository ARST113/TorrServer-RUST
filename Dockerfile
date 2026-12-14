# The seedpipe daemon as an OCI image: the static musl release binary on
# distroless (CA certificates for HTTPS trackers, nothing else), run as a
# non-root user with its state on a volume.
#
# It compiles nothing, so `docker build .` does not work. The release workflow
# (and `make image`, for this machine's architecture) builds it from static
# Linux binaries with .github/scripts/oci-context.sh, which lays out
#   amd64/seedpipe  arm64/seedpipe  armv7/seedpipe  (arm64v8/: a copy of arm64)
#   data/  (an empty directory)
#   LICENSE  NOTICE  (from the repository)  THIRD-PARTY-LICENSES.txt
# for linux/amd64, linux/arm64 and linux/arm/v7 (see docs/release.md). The
# binaries are default-feature release builds. `serve --dlna` also needs
# `docker run --network host` (Linux only) for its multicast discovery.
#
# Management from outside the container is network control, so the daemon
# refuses to start without a token:
#   docker run -d --name seedpipe -e SEEDPIPE_TOKEN=... -v seedpipe:/data \
#     -p 7373:7373 -p 6881:6881 -p 6881:6881/udp IMAGE
# Add --web-ui after `serve --no-upnp` for the browser console, or use
# packaging/docker/compose.yaml.
# Pinned by digest (the multi-arch index the v0.1.0-rc.2 build resolved);
# Dependabot's docker updates move it.
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5

ARG TARGETARCH
ARG TARGETVARIANT
COPY --chmod=0755 ${TARGETARCH}${TARGETVARIANT}/seedpipe /usr/local/bin/seedpipe
COPY LICENSE NOTICE THIRD-PARTY-LICENSES.txt /usr/share/doc/seedpipe/
# The volume's mount point, owned by the runtime user so a new volume is too.
COPY --chown=65532:65532 data /data

ENV SEEDPIPE_STATE_DIR=/data \
    SEEDPIPE_LISTEN=0.0.0.0:7373 \
    SEEDPIPE_LAN_CONTROL=1 \
    SEEDPIPE_BT_PORT=6881
VOLUME ["/data"]
EXPOSE 7373/tcp 6881/tcp 6881/udp
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/seedpipe"]
# No UPnP: a container's network is not the router's LAN.
CMD ["serve", "--no-upnp"]
