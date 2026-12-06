namespace Api;

public static class Greeting
{
    /// <summary>What the API says to <paramref name="name"/> (anyone, when it's blank).</summary>
    public static string For(string? name)
    {
        var who = string.IsNullOrWhiteSpace(name) ? "world" : name.Trim();
        return $"Hello, {who}!";
    }
}
