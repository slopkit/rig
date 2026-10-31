#!/usr/bin/env bash
# Wait for rig pipeline 16483 to finish, then report prod's version.
set -uo pipefail
export GITLAB_HOST=gitlab.techtailors.net
PIPE=16483
PROJECT=364
last=""
for i in $(seq 1 90); do
  info=$(glab api "projects/$PROJECT/pipelines/$PIPE" 2>/dev/null | python3 -c "
import json,sys
try:
    d=json.load(sys.stdin); print(d['status'], d['sha'][:8])
except Exception:
    print('unknown -')
")
  jobs=$(glab api "projects/$PROJECT/pipelines/$PIPE/jobs?per_page=100" 2>/dev/null | python3 -c "
import json,sys
try:
    jobs=json.load(sys.stdin)
except Exception:
    jobs=[]
interesting={'deploy','cram-release','publish-cram','set-version','commit-version','wait'}
rows=sorted(f\"{j['name']}={j['status']}\" for j in jobs if j['name'] in interesting)
print(' '.join(rows))
")
  line="$info | $jobs"
  if [ "$line" != "$last" ]; then
    echo "$(date +%H:%M:%S) $line"
    last="$line"
  fi
  status="${info%% *}"
  case "$status" in
    success|failed|canceled|skipped)
      echo "--- pipeline $PIPE finished: $status"
      echo -n "healthz: "
      curl -s --max-time 15 https://rig-runtime.slopkit.dev/healthz || echo "(unreachable)"
      echo
      break
      ;;
  esac
  sleep 60
done
