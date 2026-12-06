using Api;
using Xunit;

public class GreetingTests
{
    [Fact]
    public void NamesWhoItGreets() => Assert.Equal("Hello, Ada!", Greeting.For("Ada"));

    [Fact]
    public void GreetsTheWorldWhenTheNameIsBlank() => Assert.Equal("Hello, world!", Greeting.For("  "));
}
