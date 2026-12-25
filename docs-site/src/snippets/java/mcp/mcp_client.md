```java title="Java"
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import java.io.BufferedReader;
import java.io.BufferedWriter;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.nio.charset.StandardCharsets;
import java.util.Map;

public class McpClient implements AutoCloseable {
    private final Process mcpProcess;
    private final BufferedWriter stdin;
    private final BufferedReader stdout;
    private final ObjectMapper mapper = new ObjectMapper();
    private int lastId;

    public McpClient() throws IOException {
        ProcessBuilder pb = new ProcessBuilder("xberg", "mcp")
            .redirectError(ProcessBuilder.Redirect.INHERIT);
        mcpProcess = pb.start();
        stdin = new BufferedWriter(
            new OutputStreamWriter(mcpProcess.getOutputStream(), StandardCharsets.UTF_8));
        stdout = new BufferedReader(
            new InputStreamReader(mcpProcess.getInputStream(), StandardCharsets.UTF_8));

        request("initialize", Map.of(
            "protocolVersion", "2025-06-18",
            "capabilities", Map.of(),
            "clientInfo", Map.of("name", "xberg-example", "version", "1.0.0")
        ));
        send(Map.of("jsonrpc", "2.0", "method", "notifications/initialized"));
    }

    // Note: This is a custom RPC client method, not Xberg.extract() API
    public String extract(String path) throws IOException {
        JsonNode result = request("tools/call", Map.of(
            "name", "extract",
            "arguments", Map.of("input", Map.of("kind", "uri", "uri", path))
        ));
        // The text block holds the extraction result as JSON.
        return result.get("content").get(0).get("text").asText();
    }

    private void send(Map<String, Object> message) throws IOException {
        stdin.write(mapper.writeValueAsString(message));
        stdin.newLine();
        stdin.flush();
    }

    private JsonNode request(String method, Map<String, Object> params) throws IOException {
        int id = ++lastId;
        send(Map.of("jsonrpc", "2.0", "id", id, "method", method, "params", params));
        String line;
        while ((line = stdout.readLine()) != null) {
            JsonNode message = mapper.readTree(line);
            if (message.path("id").asInt() == id) {
                if (message.has("error")) {
                    throw new IOException(message.get("error").toString());
                }
                return message.get("result");
            }
        }
        throw new IOException("the server closed the connection");
    }

    public void close() throws IOException {
        stdin.close();
        stdout.close();
        mcpProcess.destroy();
    }

    public static void main(String[] args) {
        try (McpClient client = new McpClient()) {
            String content = client.extract("contract.pdf");
            System.out.println("Extracted content: " + content);
        } catch (IOException e) {
            System.err.println("Error: " + e.getMessage());
        }
    }
}
```
