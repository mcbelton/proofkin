/// What the page says to `name` (anyone, when it's blank).
export function greet(name) {
  const who = String(name ?? "").trim() || "world";
  return `Hello, ${who}!`;
}

if (typeof document !== "undefined") {
  const form = document.getElementById("greet");
  form?.addEventListener("submit", (event) => {
    event.preventDefault();
    const who = document.getElementById("who").value;
    document.getElementById("greeting").textContent = greet(who);
  });
}
