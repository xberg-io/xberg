```python title="Python"
import asyncio
import base64
from pathlib import Path

import httpx
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

MCP_URL = "http://127.0.0.1:8001/mcp"


async def main() -> None:
    # Requires MCP server running with HTTP transport:
    # xberg mcp --transport http --host 127.0.0.1 --port 8001

    async with httpx.AsyncClient(follow_redirects=True) as http_client:
        async with streamable_http_client(MCP_URL, http_client=http_client) as (
            read,
            write,
        ):
            async with ClientSession(read, write) as session:
                await session.initialize()

                tools = await session.list_tools()
                tool_names: list[str] = [t.name for t in tools.tools]
                print(f"Available tools: {tool_names}")

                # The HTTP transport refuses local paths by default, so send the bytes.
                data: str = base64.b64encode(Path("document.pdf").read_bytes()).decode()
                result = await session.call_tool(
                    "extract",
                    arguments={"input": {"kind": "bytes", "bytes": data, "mime_type": "application/pdf"}},
                )
                print(result.content[0].text)


asyncio.run(main())
```
