```python title="Python"
from langchain.agents import initialize_agent, AgentType
from langchain.tools import Tool
from langchain_openai import ChatOpenAI
import itertools
import json
import subprocess

mcp_process = subprocess.Popen(
    ["xberg", "mcp"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
)


def send(message: dict) -> None:
    mcp_process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}).encode() + b"\n")
    mcp_process.stdin.flush()


def request(request_id: int, method: str, params: dict) -> dict:
    send({"id": request_id, "method": method, "params": params})
    # Skip notifications until the response to this request arrives.
    for line in mcp_process.stdout:
        response: dict = json.loads(line)
        if response.get("id") == request_id:
            if "error" in response:
                raise RuntimeError(response["error"]["message"])
            return response["result"]
    raise RuntimeError("the server closed the connection")


request_ids = itertools.count(1)
request(
    next(request_ids),
    "initialize",
    {
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "xberg-example", "version": "1.0.0"},
    },
)
send({"method": "notifications/initialized"})


def extract(path: str) -> str:
    result = request(
        next(request_ids),
        "tools/call",
        {"name": "extract", "arguments": {"input": {"kind": "uri", "uri": path}}},
    )
    # The text block holds the extraction result as JSON.
    return result["content"][0]["text"]


tools: list[Tool] = [
    Tool(name="extract_document", func=extract, description="Extract")
]

llm = ChatOpenAI(temperature=0)
agent = initialize_agent(
    tools, llm, agent=AgentType.ZERO_SHOT_REACT_DESCRIPTION
)
```
