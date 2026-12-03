FROM python:3.13-slim-bookworm@sha256:f0fa218d5b06f9b9235024fa061cde2cb141f726de52134471053d2d9b5324a3

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    SYMBOLS_DB_PATH=/data/symbols.db \
    SYMBOLS_HTTP_HOST=0.0.0.0

WORKDIR /app

RUN groupadd --system --gid 10001 symbols \
    && useradd --system --uid 10001 --gid symbols --no-create-home symbols \
    && mkdir -p /data \
    && chown 10001:10001 /data

COPY --chown=10001:10001 bin/symbols/service.py bin/symbols/server.py /app/

USER 10001:10001

EXPOSE 8790

ENTRYPOINT ["python3"]
CMD ["/app/service.py"]
