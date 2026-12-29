FROM searxng/searxng:2026.12.26-34c191342@sha256:65fbc80818551d6709ec3e231a4c33fa10fa51102be750fae1cffa0f5d29103b
# It only reads its settings when it starts. Inside the image, a change to them
# makes another container, instead of waiting for somebody to restart this one.
COPY searxng/settings.yml /etc/searxng/settings.yml
