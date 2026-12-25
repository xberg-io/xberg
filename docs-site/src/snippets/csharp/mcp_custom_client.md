```csharp title="C#"
using System;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;

var processInfo = new ProcessStartInfo
{
    FileName = "xberg",
    Arguments = "mcp",
    UseShellExecute = false,
    RedirectStandardInput = true,
    RedirectStandardOutput = true,
    StandardOutputEncoding = Encoding.UTF8
};

using var process = Process.Start(processInfo)
    ?? throw new InvalidOperationException("Failed to start the xberg MCP server process");

async Task SendAsync(object message)
{
    await process.StandardInput.WriteLineAsync(JsonSerializer.Serialize(message));
    await process.StandardInput.FlushAsync();
}

// Reads until the response to request id arrives, skipping notifications.
async Task<JsonElement> ResultOfAsync(int id)
{
    while (await process.StandardOutput.ReadLineAsync() is { } line)
    {
        using var message = JsonDocument.Parse(line);
        var root = message.RootElement;
        if (!root.TryGetProperty("id", out var messageId) || messageId.GetInt32() != id)
        {
            continue;
        }
        if (root.TryGetProperty("error", out var error))
        {
            throw new InvalidOperationException(error.ToString());
        }
        return root.GetProperty("result").Clone();
    }
    throw new InvalidOperationException("The server closed the connection");
}

await SendAsync(new
{
    jsonrpc = "2.0",
    id = 1,
    method = "initialize",
    @params = new
    {
        protocolVersion = "2025-06-18",
        capabilities = new { },
        clientInfo = new { name = "xberg-example", version = "1.0.0" }
    }
});
await ResultOfAsync(1);
await SendAsync(new { jsonrpc = "2.0", method = "notifications/initialized" });

await SendAsync(new
{
    jsonrpc = "2.0",
    id = 2,
    method = "tools/call",
    @params = new
    {
        name = "extract",
        arguments = new { input = new { kind = "uri", uri = "document.pdf" } }
    }
});
var result = await ResultOfAsync(2);

// The text block holds the extraction result as JSON.
Console.WriteLine(result.GetProperty("content")[0].GetProperty("text").GetString());

process.StandardInput.Close();
await process.WaitForExitAsync();
```
