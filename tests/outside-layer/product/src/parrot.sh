# The product: says back what it is told, or serves this directory.
if [ "${1:-}" = serve ]; then
  exec python3 -m http.server --bind "${PARROT_LISTEN%:*}" "${PARROT_LISTEN##*:}"
fi
echo "parrot: $*"
