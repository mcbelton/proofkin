package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestGreetNamesWhoItGreets(t *testing.T) {
	if got := Greet("Ada"); got != "Hello, Ada!" {
		t.Fatalf("Greet(Ada) = %q", got)
	}
	if got := Greet("  "); got != "Hello, world!" {
		t.Fatalf("Greet(blank) = %q", got)
	}
}

func TestHealthAnswersOk(t *testing.T) {
	server := httptest.NewServer(Handler())
	defer server.Close()
	res, err := http.Get(server.URL + "/health")
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	var body map[string]string
	if err := json.NewDecoder(res.Body).Decode(&body); err != nil {
		t.Fatal(err)
	}
	if res.StatusCode != http.StatusOK || body["status"] != "ok" {
		t.Fatalf("GET /health = %d %v", res.StatusCode, body)
	}
}
