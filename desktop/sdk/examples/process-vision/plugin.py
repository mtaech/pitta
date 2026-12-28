#!/usr/bin/env python3
"""Pitta 原生进程插件示例：本地 Socket 上的长度前缀 JSON-RPC 2.0 模拟识别。

宿主在 plugin.toml 的 [process] 中声明 command = "plugin.py" 后，会创建本地 Socket，
并通过环境变量 PITTA_SOCKET 把端点传给插件进程（Unix 为 socket 路径，Windows 为
tcp://127.0.0.1:<port>）。本脚本连接该 Socket，按「4 字节大端长度 + UTF-8 JSON」帧
收发双向 JSON-RPC 2.0。真实插件可在这条连接上发起 host.inference.vision.* 请求；
本示例不加载真实模型，classify 与 embed 返回确定性模拟结果，用于验证进程协议接线
与插件打包流程。
"""

import hashlib
import json
import os
import socket
import struct
import time

PROTOCOL_VERSION = 2
MAX_FRAME_BYTES = 256 * 1024 * 1024
CONNECT_TIMEOUT_SECONDS = 15.0

SIMULATED_TAXA = [
    {
        "taxonId": None,
        "cnName": "麻雀",
        "latinName": "Passer montanus",
        "cnLevel": "species",
        "ranks": ["动物界", "脊索动物门", "鸟纲", "雀形目", "雀科", "麻雀属", "麻雀"],
    },
    {
        "taxonId": None,
        "cnName": "白头鹎",
        "latinName": "Pycnonotus sinensis",
        "cnLevel": "species",
        "ranks": ["动物界", "脊索动物门", "鸟纲", "雀形目", "鹎科", "鹎属", "白头鹎"],
    },
    {
        "taxonId": None,
        "cnName": "喜鹊",
        "latinName": "Pica pica",
        "cnLevel": "species",
        "ranks": ["动物界", "脊索动物门", "鸟纲", "雀形目", "鸦科", "喜鹊属", "喜鹊"],
    },
]

EMBED_DIM = 8


def _digest(params):
    """用 bbox 与图像字节生成稳定的摘要，保证同一输入得到同一结果。"""
    image_png = params.get("image_png_b64") or params.get("image_png") or ""
    bbox = params.get("bbox") or []
    payload = json.dumps({"image_png": image_png, "bbox": bbox}, sort_keys=True, ensure_ascii=True)
    return hashlib.sha256(payload.encode("utf-8")).digest()


def _simulate_classify(params):
    digest = _digest(params)
    top = digest[0] % len(SIMULATED_TAXA)
    confidence = round(70.0 + (digest[1] % 2000) / 100.0, 2)
    candidates = []
    for offset in (1, 2):
        idx = (top + offset) % len(SIMULATED_TAXA)
        candidates.append({
            "classIndex": 1000 + idx,
            "confidence": round(max(confidence - 8.0 * offset, 0.0), 2),
            "taxon": SIMULATED_TAXA[idx],
        })
    return {
        "taxon": SIMULATED_TAXA[top],
        "class_index": 1000 + top,
        "confidence": confidence,
        "candidates": candidates,
        "failure": "none",
    }


def _simulate_embed(params):
    digest = _digest(params)
    vector = [round((digest[i % len(digest)] / 255.0) * 2.0 - 1.0, 6) for i in range(EMBED_DIM)]
    return {"vector": vector}


def _handle(method, params):
    if method == "initialize":
        return {
            "protocolVersion": PROTOCOL_VERSION,
            "name": "org.pitta.process-vision",
            "methods": ["initialize", "classify", "embed"],
        }
    if method == "classify":
        return _simulate_classify(params)
    if method == "embed":
        return _simulate_embed(params)
    raise LookupError(f"method not found: {method}")


def _connect(endpoint):
    if endpoint.startswith("tcp://"):
        host, _, port = endpoint[len("tcp://"):].rpartition(":")
        return socket.create_connection((host, int(port)), timeout=CONNECT_TIMEOUT_SECONDS)
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(CONNECT_TIMEOUT_SECONDS)
    sock.connect(endpoint)
    return sock


def _connect_with_retry():
    endpoint = os.environ.get("PITTA_SOCKET")
    if not endpoint:
        raise SystemExit("缺少 PITTA_SOCKET 环境变量")
    deadline = time.monotonic() + CONNECT_TIMEOUT_SECONDS
    last_error = None
    while time.monotonic() < deadline:
        try:
            sock = _connect(endpoint)
            _handshake_if_needed(sock, endpoint)
            sock.settimeout(None)
            return sock
        except OSError as exc:
            last_error = exc
            time.sleep(0.02)
    raise SystemExit(f"连接宿主 Socket 失败: {endpoint}: {last_error}")


def _read_exact(sock, size):
    chunks = []
    remaining = size
    while remaining > 0:
        chunk = sock.recv(remaining)
        if not chunk:
            return None
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def _read_message(sock):
    header = _read_exact(sock, 4)
    if header is None:
        return None
    length = struct.unpack(">I", header)[0]
    if length == 0 or length > MAX_FRAME_BYTES:
        raise ValueError(f"非法帧长度: {length}")
    body = _read_exact(sock, length)
    if body is None:
        return None
    return json.loads(body.decode("utf-8"))


def _write_message(sock, message):
    body = json.dumps(message, ensure_ascii=False).encode("utf-8")
    sock.sendall(struct.pack(">I", len(body)) + body)


def _write_result(sock, request_id, result):
    _write_message(sock, {"jsonrpc": "2.0", "id": request_id, "result": result})


def _write_error(sock, request_id, code, message):
    _write_message(sock, {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}})


def _handshake_if_needed(sock, endpoint):
    """回环 TCP 连接首帧需提交宿主下发的一次性令牌；Unix Socket 跳过。"""
    token = os.environ.get("PITTA_TOKEN")
    if not token or not endpoint.startswith("tcp://"):
        return
    _write_message(sock, {
        "jsonrpc": "2.0",
        "id": 0,
        "method": "pitta.handshake",
        "params": {"token": token},
    })
    response = _read_message(sock)
    if not isinstance(response, dict) or response.get("error"):
        raise OSError(f"宿主握手鉴权失败: {response}")


def main():
    sock = _connect_with_retry()
    try:
        while True:
            try:
                request = _read_message(sock)
            except (ValueError, json.JSONDecodeError) as exc:
                _write_error(sock, None, -32700, f"Parse error: {exc}")
                continue
            if request is None:
                break
            if not isinstance(request, dict):
                _write_error(sock, None, -32600, "Invalid Request")
                continue
            method = request.get("method")
            if not isinstance(method, str):
                # 本示例不主动发起宿主服务请求，因此收到的非请求消息只能是响应或异常输入。
                continue
            request_id = request.get("id")
            params = request.get("params") or {}
            if not isinstance(params, dict):
                params = {}
            try:
                result = _handle(method, params)
            except LookupError as exc:
                if request_id is not None:
                    _write_error(sock, request_id, -32601, str(exc))
                continue
            except Exception as exc:  # noqa: BLE001 - 返回 JSON-RPC 内部错误，不让进程退出
                if request_id is not None:
                    _write_error(sock, request_id, -32603, str(exc))
                continue
            if request_id is not None:
                _write_result(sock, request_id, result)
    finally:
        sock.close()


if __name__ == "__main__":
    try:
        main()
    except (BrokenPipeError, ConnectionResetError):
        pass
