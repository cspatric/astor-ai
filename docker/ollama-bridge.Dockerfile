FROM alpine:3.23
RUN apk add --no-cache socat
USER nobody
# Ollama listens only on the host's loopback, which containers cannot reach.
# This container shares the host network and hands Ollama over as a Unix socket,
# so nothing new is exposed on any network interface.
ENTRYPOINT ["socat", "UNIX-LISTEN:/run/ollama/ollama.sock,fork,unlink-early,mode=600"]
CMD ["TCP:127.0.0.1:11434"]
