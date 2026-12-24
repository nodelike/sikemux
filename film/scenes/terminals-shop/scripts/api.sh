printf '\033[32m[api]\033[0m loading env from .env.development\n'
printf '\033[32m[api]\033[0m connecting to localhost:5432\n'
if [ -f .db-up ]; then
  printf '\033[32m[api]\033[0m listening on http://localhost:8787\n'
  exec sleep 86400
fi
printf '\033[31mError: connect ECONNREFUSED 127.0.0.1:5432\033[0m\n'
printf '    at afterConnect (node:net:1611:16)\n'
printf '\033[31m[api] exited with code 1\033[0m\n'
exit 1
