from __future__ import annotations

import json
import os
import socket
from dataclasses import dataclass
from pathlib import Path
from typing import Any


class VantIpcError(RuntimeError):
    """Raised when the local vantd IPC endpoint returns an error or is unreachable."""


@dataclass(frozen=True)
class ProxyConfig:
    base_url: str
    openai_base_url: str
    api_key: str


def default_config_dir() -> Path:
    xdg = os.environ.get("XDG_CONFIG_HOME")
    if xdg:
        return Path(xdg) / "vant"
    return Path.home() / ".config" / "vant"


def default_ipc_socket(config_dir: Path | None = None) -> Path:
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR")
    if runtime_dir:
        return Path(runtime_dir) / "vantd.sock"
    base = config_dir or default_config_dir()
    return base / "vantd.sock"


class VantClient:
    """Lightweight client for local vantd IPC control and hardened proxy configuration."""

    def __init__(
        self,
        socket_path: str | Path | None = None,
        proxy_port: int = 11434,
        config_dir: str | Path | None = None,
    ) -> None:
        self.config_dir = Path(config_dir) if config_dir else default_config_dir()
        self.socket_path = (
            Path(socket_path) if socket_path else default_ipc_socket(self.config_dir)
        )
        self.proxy_port = proxy_port

    def _call_ipc(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        payload: dict[str, Any] = {"method": method}
        if params is not None:
            payload["params"] = params
        encoded = (json.dumps(payload) + "\n").encode("utf-8")

        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(5.0)
            sock.connect(str(self.socket_path))
            sock.sendall(encoded)
            chunks: list[bytes] = []
            while True:
                data = sock.recv(4096)
                if not data:
                    break
                chunks.append(data)
                if b"\n" in data:
                    break

        raw = b"".join(chunks).decode("utf-8").splitlines()[0]
        resp = json.loads(raw)
        if not resp.get("ok"):
            raise VantIpcError(resp.get("error") or f"IPC call '{method}' failed")
        return resp.get("data") or {}

    def status(self) -> dict[str, Any]:
        return self._call_ipc("status")

    def list_pool(self, pool: str = "default") -> dict[str, Any]:
        return self._call_ipc("pool_list", {"pool": pool})

    def create_invite(
        self,
        models: list[str] | None = None,
        ttl_secs: int = 14400,
        max_concurrent: int = 4,
        rpm: int = 60,
        renewable: bool = False,
    ) -> dict[str, Any]:
        return self._call_ipc(
            "invite",
            {
                "models": models or [],
                "ttl_secs": ttl_secs,
                "max_concurrent": max_concurrent,
                "rpm": rpm,
                "renewable": renewable,
            },
        )

    def revoke(self, token_id: str) -> dict[str, Any]:
        return self._call_ipc("revoke", {"token_id": token_id})

    def load_local_api_key(self) -> str:
        key_path = self.config_dir / "local_api_key"
        if not key_path.exists():
            raise FileNotFoundError(
                f"Local Vant API key not found at {key_path}. Run 'vant env' or 'vantd' first."
            )
        return key_path.read_text(encoding="utf-8").strip()

    def proxy_config(self) -> ProxyConfig:
        base = f"http://127.0.0.1:{self.proxy_port}"
        return ProxyConfig(
            base_url=base,
            openai_base_url=f"{base}/v1",
            api_key=self.load_local_api_key(),
        )

    def get_openai_client(self) -> Any:
        try:
            from openai import OpenAI  # type: ignore[import-not-found]
        except ImportError as exc:
            raise ImportError(
                "Install the 'openai' package to use get_openai_client()"
            ) from exc
        cfg = self.proxy_config()
        return OpenAI(base_url=cfg.openai_base_url, api_key=cfg.api_key)

    def get_anthropic_client(self) -> Any:
        try:
            from anthropic import Anthropic  # type: ignore[import-not-found]
        except ImportError as exc:
            raise ImportError(
                "Install the 'anthropic' package to use get_anthropic_client()"
            ) from exc
        cfg = self.proxy_config()
        return Anthropic(base_url=cfg.base_url, api_key=cfg.api_key)
