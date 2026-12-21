#!/usr/bin/env python3
"""Example backend for the Greeter app. Standard library only, loopback only.

POST /orders accepts an order (202) and stores it a second later, as a queue
would. GET /orders lists the stored orders and needs `Bearer $GREETER_TOKEN`.
Orders live in memory: restart it to start clean. It accepts and then loses the
orders of the customer `Lost`, the bug that order_lost_negative.yaml catches.
"""
import json
import os
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = 18473
TOKEN = os.environ["GREETER_TOKEN"]
orders = []


class Handler(BaseHTTPRequestHandler):
    def reply(self, status, value):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        order = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if order["customer"] != "Lost":
            threading.Timer(1, orders.append, [order]).start()
        self.reply(202, {"accepted": True})

    def do_GET(self):
        if self.headers["Authorization"] != f"Bearer {TOKEN}":
            return self.reply(401, {"error": "bad token"})
        self.reply(200, {"orders": orders})


server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
print(f"listening on 127.0.0.1:{PORT}", flush=True)
server.serve_forever()
