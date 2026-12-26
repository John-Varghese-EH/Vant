#!/usr/bin/env bash
set -euo pipefail

MODEL="${1:-qwen2.5-coder:32b}"
PROMPT="${2:-Write a 60-word explanation of QUIC stream multiplexing.}"
LOCAL_URL="${VANT_LOCAL_BACKEND:-http://127.0.0.1:11434}"
VANT_PROXY_URL="${VANT_PROXY_URL:-http://127.0.0.1:11434}"
API_KEY="${VANT_API_KEY:-}"

measure_endpoint() {
  local label="$1"
  local url="$2"
  local auth_header=()
  if [ -n "${API_KEY}" ]; then
    auth_header=(-H "Authorization: Bearer ${API_KEY}")
  fi

  local payload
  payload=$(printf '{"model":"%s","messages":[{"role":"user","content":"%s"}],"stream":true}' "${MODEL}" "${PROMPT}")

  local start_ns first_byte_ns end_ns chunk_count=0
  start_ns=$(date +%s%N)
  first_byte_ns=0

  while IFS= read -r line; do
    if [ "${first_byte_ns}" -eq 0 ] && [[ "${line}" == data:* ]]; then
      first_byte_ns=$(date +%s%N)
    fi
    if [[ "${line}" == data:* ]] && [[ "${line}" != "data: [DONE]" ]]; then
      chunk_count=$((chunk_count + 1))
    fi
  done < <(curl -fsSN "${auth_header[@]}" -H "Content-Type: application/json" -d "${payload}" "${url}/v1/chat/completions")

  end_ns=$(date +%s%N)
  if [ "${first_byte_ns}" -eq 0 ]; then
    first_byte_ns="${end_ns}"
  fi

  local ttft_ms total_ms tps
  ttft_ms=$(( (first_byte_ns - start_ns) / 1000000 ))
  total_ms=$(( (end_ns - start_ns) / 1000000 ))
  if [ "${total_ms}" -gt 0 ]; then
    tps=$(awk "BEGIN { printf \"%.2f\", (${chunk_count} * 1000.0) / ${total_ms} }")
  else
    tps="0.00"
  fi

  printf "%-22s | TTFT: %6d ms | Total: %6d ms | Chunks: %4d | Est. tok/s: %s\n" \
    "${label}" "${ttft_ms}" "${total_ms}" "${chunk_count}" "${tps}"
}

echo "Benchmarking model: ${MODEL}"
echo "--------------------------------------------------------------------------------"
measure_endpoint "Local Loopback" "${LOCAL_URL}"
if [ "${VANT_PROXY_URL}" != "${LOCAL_URL}" ]; then
  measure_endpoint "Vant P2P / Relayed" "${VANT_PROXY_URL}"
fi
