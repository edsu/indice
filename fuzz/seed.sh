#!/bin/sh
# Seed each target's corpus from the test fixtures. Run from fuzz/.
set -eu
fixtures=../crates/indice-lib/tests/fixtures
mkdir -p corpus/wacz corpus/warc corpus/warc_slice corpus/wacz_members
cp "$fixtures"/*.wacz corpus/wacz/
for f in "$fixtures"/*.warc.gz; do
    cp "$f" corpus/warc_slice/
    gunzip -c "$f" > "corpus/warc/$(basename "$f" .gz)"
done

# The rest start from a few hand-written inputs.
mkdir -p corpus/search corpus/byte_range corpus/markdown corpus/html corpus/image
i=0
for q in 'climate' 'title:"sea levels"' 'climate -crawl:c2' 'year:[1990 TO 2022]' \
    'domain:example.com AND (sea OR mer)' 'collection:climate status:404' 'sea*' '"le climat"~2'; do
    i=$((i + 1)); printf '%s' "$q" > "corpus/search/$i"
done
i=0
for r in 'bytes=0-9' 'bytes=90-' 'bytes=-10' 'bytes=10-5'; do
    i=$((i + 1)); { printf 'd\000\000\000\000\000\000\000'; printf '%s' "$r"; } > "corpus/byte_range/$i"
done
printf '# T\n\n*a* [l](https://x.test "t") <b>x</b>\n\n3. one\n\n```rust\nx\n```\n' > corpus/markdown/1
printf '[x](javascript:alert(1)) [y](&#106;avascript:1) ![i](data:x)\n' > corpus/markdown/2
printf '<!doctype html><html lang="en"><head><title>T</title><meta name="description" content="d"><meta name="keywords" content="k"><meta name="author" content="a"><meta property="og:image" content="/i.png"></head><body><h1>H</h1><h2>S</h2><p>text <b>b</b></p><script>x()</script><style>p{}</style><noscript>n</noscript><img src="a.jpg"><img srcset="b.jpg 1x, c.jpg 2x"></body></html>' > corpus/html/1
printf '<html><head><meta property="og:description" content="o"><meta property="article:author" content="r"><meta name="twitter:image" content="t.png"><table><tr><td><b><i>x</b>y</i><select><option>z</table>' > corpus/html/2
cp seeds/image/* corpus/image/
mkdir -p corpus/request
i=0
while IFS='|' read -r path query value; do
    i=$((i + 1)); printf '%s\000%s\000%s' "$path" "$query" "$value" > "corpus/request/$i"
done <<'EOF'
/crawl/aeea520d/20250421164752/https://www.climate.gov/|q=1|Wed, 01 Jan 2020 00:00:00 GMT
/collection/c/2025/https:/ex.test/a||2025-04-01
/api/timegate/https://ex.test/s|q=a+b&r=%20c|Mon, 01 Jun 2026 00:00:00 GMT
/api/timemap/link/http:/ex.test/||20250401120000
/api/timemap/json/https://ex.test/%E2%9C%93||2025-04-01T12:00:00Z
/api/timegate/20200101/https://ex.test/a|q=1|Mon, 01 Jun 2026 00:00:00 GMT
/api/timegate/20201399/http:/ex.test/||
/api/timegate/20200101000000123/https://ex.test/2021|y=2020|
EOF
mkdir -p corpus/http_body
{ printf '\000gzip\000'; printf '<html><title>T</title>text</html>' | gzip -c; } > corpus/http_body/1
printf '\001\000%b' '5\r\nhello\r\n0\r\n\r\n' > corpus/http_body/2
{ printf '\001gzip, deflate\000'; printf 'x' | gzip -c; } > corpus/http_body/3
printf '\000br\000\013\002\200<html>\003' > corpus/http_body/4
mkdir -p corpus/mcp
printf '%s' '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' > corpus/mcp/1
printf '%s' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":{"query":"\"sea level\" -climate site:example.com","limit":5}}}' > corpus/mcp/2
printf '%s' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"resolve_url","arguments":{"url":"https://例え.jp/ü?q=%E2%9C%93#frag","datetime":"20200101","limit":1000000}}}' > corpus/mcp/3
printf '%s' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"search","arguments":{"query":"title:*"}}}' > corpus/mcp/4
