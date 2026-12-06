package main

import (
	"encoding/json"
	"log"
	"net/http"
	"os"
	"strings"
)

// Greet is what the service says to name (anyone, when it's blank).
func Greet(name string) string {
	who := strings.TrimSpace(name)
	if who == "" {
		who = "world"
	}
	return "Hello, " + who + "!"
}

// Handler answers GET /health and GET /hello?name=... with JSON.
func Handler() http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /health", func(w http.ResponseWriter, r *http.Request) {
		answer(w, http.StatusOK, map[string]string{"status": "ok"})
	})
	mux.HandleFunc("GET /hello", func(w http.ResponseWriter, r *http.Request) {
		answer(w, http.StatusOK, map[string]string{"message": Greet(r.URL.Query().Get("name"))})
	})
	return mux
}

func answer(w http.ResponseWriter, status int, body any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}

func main() {
	port := os.Getenv("PORT")
	if port == "" {
		port = "8080"
	}
	log.Printf("Listening on http://localhost:%s", port)
	log.Fatal(http.ListenAndServe(":"+port, Handler()))
}
