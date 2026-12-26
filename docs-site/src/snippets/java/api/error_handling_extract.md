```java title="Java"
import java.io.ByteArrayOutputStream;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.UUID;
import com.fasterxml.jackson.databind.ObjectMapper;

HttpClient client = HttpClient.newHttpClient();
String boundary = "xberg-" + UUID.randomUUID();
ByteArrayOutputStream body = new ByteArrayOutputStream();
body.write(("--" + boundary + "\r\n"
    + "Content-Disposition: form-data; name=\"files\"; filename=\"document.pdf\"\r\n"
    + "Content-Type: application/pdf\r\n\r\n").getBytes(StandardCharsets.UTF_8));
body.write(Files.readAllBytes(Paths.get("document.pdf")));
body.write(("\r\n--" + boundary + "--\r\n").getBytes(StandardCharsets.UTF_8));

var request = HttpRequest.newBuilder()
    .uri(URI.create("http://localhost:8000/v2/extract"))
    .header("Content-Type", "multipart/form-data; boundary=" + boundary)
    .POST(HttpRequest.BodyPublishers.ofByteArray(body.toByteArray()))
    .build();

HttpResponse<String> response = client.send(request, HttpResponse.BodyHandlers.ofString());

if (response.statusCode() != 200) {
    ObjectMapper mapper = new ObjectMapper();
    var error = mapper.readTree(response.body());
    System.err.println("Error: " + error.get("code").asText() + " - " + error.get("message").asText());
} else {
    System.out.println("Success: " + response.body());
}
```
