using Api;

var builder = WebApplication.CreateBuilder(args);
var app = builder.Build();

app.MapGet("/health", () => Results.Ok(new { status = "ok" }));
app.MapGet("/hello", (string? name) => Results.Ok(new { message = Greeting.For(name) }));

app.Run();
