# Teambrew team server image (plan, 9.2): the static teambrew binary on an
# empty base, run as a non-root user, with its data in /data.
#
# The binary is built first (static, musl, with the UI inside), so the image
# holds nothing else: no shell, no package manager. docker/build-image.sh
# does both steps:
#
#   ./docker/build-image.sh teambrew:local
#
# or by hand:
#
#   ./scripts/build-static.sh
#   mkdir -p docker/dist && cp desktop/resources/teambrew docker/dist/
#   docker build -f docker/Dockerfile -t teambrew:local docker/dist

FROM busybox:1.37 AS prep
# The data folder belongs to the user the server runs as, and only to it.
RUN mkdir -p /out/data /out/tmp && chmod 700 /out/data && chmod 1777 /out/tmp
COPY teambrew /out/teambrew
RUN chmod 0755 /out/teambrew

FROM scratch
COPY --from=prep --chown=65532:65532 /out/data /data
# SQLite spills large sorts here; compose mounts a tmpfs over it.
COPY --from=prep /out/tmp /tmp
COPY --from=prep /out/teambrew /usr/local/bin/teambrew
ENV TEAMBREW_DATA_DIR=/data \
    TEAMBREW_BIND=0.0.0.0:8080 \
    HOME=/data \
    TMPDIR=/tmp
USER 65532:65532
VOLUME ["/data"]
EXPOSE 8080
# /healthz answers during setup too, so the container is healthy before
# the owner exists.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
  CMD ["/usr/local/bin/teambrew", "healthcheck", "--url", "http://127.0.0.1:8080"]
ENTRYPOINT ["/usr/local/bin/teambrew"]
CMD ["serve"]
