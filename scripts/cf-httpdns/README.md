# DiRenJie (DRJ) Cloudflare HTTPDNS Worker

为 DRJ 提供边缘 DoH/HTTPDNS JSON 接口，作为多级 HTTPDNS 解析链的第一优先级（`DRJ_HTTPDNS_URL`），失败时自动降级到 **AliDNS (`dns.alidns.com`) → DNSPod (`doh.pub`) → `1.1.1.1`**。

## 部署步骤

1. 登录 Cloudflare 并部署 Worker：

```sh
cd scripts/cf-httpdns
npx wrangler login
npx wrangler deploy
```

2. （可选）配置访问令牌，防止被公开滥用：

```sh
npx wrangler secret put DRJ_HTTPDNS_TOKEN
```

3. 在运行 DRJ 的环境中配置环境变量（建议使用自定义域名以避免 `workers.dev` 在部分地区受限）：

```sh
export DRJ_HTTPDNS_URL="https://dns.your-domain.com/dns-query"
# 如果设置了 secret：
export DRJ_HTTPDNS_TOKEN="your-token"
```

在 Windows PowerShell 中：

```powershell
$env:DRJ_HTTPDNS_URL = "https://dns.your-domain.com/dns-query"
$env:DRJ_HTTPDNS_TOKEN = "your-token"
```
