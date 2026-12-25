```bash title="Bash"
# Default: http://127.0.0.1:8000
xberg serve

# Custom host and port; a host beyond loopback needs a token
XBERG_API_TOKEN="$(openssl rand -hex 32)" xberg serve -H 0.0.0.0 -p 3000

# With configuration file
xberg serve --config xberg.toml

```
