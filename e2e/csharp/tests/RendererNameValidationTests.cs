using Xunit;

namespace Xberg;

public class RendererNameValidationTests {
  [Fact]
  public void RejectsWhitespaceBeforeInitializingRenderer() {
    var renderer = new InvalidNameRenderer();

    var exception = Assert.Throws<InvalidOperationException>(
        () => { RendererBridge.Register(renderer); });

    Assert.Contains("Plugin name 'fixture renderer' cannot contain whitespace",
                    exception.Message);
    Assert.Equal(0, renderer.InitializeCount);
    Assert.DoesNotContain(renderer.Name, XbergConverter.ListRenderers());
  }

  private sealed class InvalidNameRenderer : IRenderer {
    public string Name => "fixture renderer";
    public string Version => "1.0.0";
    public int InitializeCount { get; private set; }

    public void Initialize() => InitializeCount++;
    public void Shutdown() { }

    public string RenderResult(ExtractedDocument result) => string.Empty;
    public RendererCapabilities Capabilities { get; } = new();
  }
}
