# Vant Python SDK (`vant-sdk`)

Lightweight Python client for `vantd` local IPC control and pre-configured OpenAI/Anthropic gateway clients.

## Usage

```python
from vant_sdk import VantClient

vant = VantClient()
print(vant.status())

openai_client = vant.get_openai_client()
anthropic_client = vant.get_anthropic_client()
```

## Tests

```bash
python3 -m unittest discover -s tests
```
