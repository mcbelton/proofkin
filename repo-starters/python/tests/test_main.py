import json
import threading
import unittest
from urllib.request import urlopen

from app.main import greet, serve


class GreetTest(unittest.TestCase):
    def test_greet_names_who_it_greets(self) -> None:
        self.assertEqual(greet("Ada"), "Hello, Ada!")

    def test_greet_greets_the_world_when_the_name_is_blank(self) -> None:
        self.assertEqual(greet("  "), "Hello, world!")


class ServiceTest(unittest.TestCase):
    def setUp(self) -> None:
        self.server = serve(0)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}"

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def test_health_answers_ok(self) -> None:
        with urlopen(f"{self.base}/health") as reply:
            self.assertEqual(reply.status, 200)
            self.assertEqual(json.load(reply), {"status": "ok"})

    def test_hello_greets_by_name(self) -> None:
        with urlopen(f"{self.base}/hello?name=Ada") as reply:
            self.assertEqual(json.load(reply), {"message": "Hello, Ada!"})


if __name__ == "__main__":
    unittest.main()
