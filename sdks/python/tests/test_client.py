import json
import socket
import tempfile
import threading
import unittest
from pathlib import Path

from vant_sdk import VantClient


class TestVantClient(unittest.TestCase):
    def test_ipc_roundtrip_and_proxy_config(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            sock_path = tmp_dir / "vantd.sock"
            (tmp_dir / "local_api_key").write_text("vant_sk_test_key_12345\n", encoding="utf-8")

            received: list[dict] = []
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(sock_path))
            server.listen(4)

            stop_flag = threading.Event()

            def serve() -> None:
                server.settimeout(0.2)
                while not stop_flag.is_set():
                    try:
                        conn, _ = server.accept()
                    except TimeoutError:
                        continue
                    with conn:
                        raw = conn.recv(4096).decode("utf-8").strip()
                        req = json.loads(raw)
                        received.append(req)
                        method = req["method"]
                        if method == "status":
                            data = {"endpoint_id": "node-123", "active_sessions": 1}
                        elif method == "pool_list":
                            data = {"pool": {"name": "default", "peers": []}}
                        elif method == "invite":
                            data = {"token_id": "tok-1", "invite": "vant://abc"}
                        elif method == "revoke":
                            data = {"token_id": req["params"]["token_id"], "terminated_sessions": 1}
                        else:
                            data = {}
                        conn.sendall((json.dumps({"ok": True, "data": data}) + "\n").encode("utf-8"))

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            try:
                client = VantClient(socket_path=sock_path, proxy_port=11434, config_dir=tmp_dir)
                st = client.status()
                self.assertEqual(st["endpoint_id"], "node-123")

                pool = client.list_pool("default")
                self.assertEqual(pool["pool"]["name"], "default")

                inv = client.create_invite(models=["qwen3.8-27b"], ttl_secs=3600, max_concurrent=2)
                self.assertEqual(inv["token_id"], "tok-1")

                rev = client.revoke("tok-1")
                self.assertEqual(rev["terminated_sessions"], 1)

                cfg = client.proxy_config()
                self.assertEqual(cfg.base_url, "http://127.0.0.1:11434")
                self.assertEqual(cfg.openai_base_url, "http://127.0.0.1:11434/v1")
                self.assertEqual(cfg.api_key, "vant_sk_test_key_12345")
                self.assertEqual(len(received), 4)
            finally:
                stop_flag.set()
                t.join(timeout=2)
                server.close()


if __name__ == "__main__":
    unittest.main()
