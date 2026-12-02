#!/bin/sh
# macOS 설치본을 서명할 자체 서명 코드 서명 인증서 "thuminal codesign" 을 만든다. 한 번만 돌린다.
# ad-hoc 서명(-)은 빌드마다 신원(cdhash)이 바뀌어 macOS 가 업데이트할 때마다 권한(TCC)을 다시 묻는다.
# 같은 인증서로 서명하면 지정 요구 조건이 "이 인증서 + 번들 id" 로 고정돼 권한이 이어진다.
# 만든 것:
#   로그인 키체인에 인증서 · 개인 키 (build-app.sh 가 쓴다)
#   ~/.tauri/thuminal-codesign.p12 (암호는 키체인 thuminal-codesign-p12). CI secret 으로 넣는다:
#     base64 -i ~/.tauri/thuminal-codesign.p12 | gh secret set APPLE_CERTIFICATE
#     security find-generic-password -a thuminal -s thuminal-codesign-p12 -w | gh secret set APPLE_CERTIFICATE_PASSWORD
# 이 인증서를 잃으면 다음 업데이트에서 권한을 한 번 더 줘야 한다.
set -eu
name="thuminal codesign"
p12="$HOME/.tauri/thuminal-codesign.p12"
if security find-certificate -c "$name" >/dev/null 2>&1; then
  echo "이미 있다: $name"
  exit 0
fi
mkdir -p "$HOME/.tauri"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/cert.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF
openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$tmp/cert.cnf" \
  -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null
pass="$(openssl rand -hex 16)"
# macOS security 는 OpenSSL 3 기본(AES) p12 를 못 읽으므로 옛 암호화로 만든다
openssl pkcs12 -export -legacy -inkey "$tmp/key.pem" -in "$tmp/cert.pem" -name "$name" \
  -out "$p12" -passout "pass:$pass" 2>/dev/null \
  || openssl pkcs12 -export -inkey "$tmp/key.pem" -in "$tmp/cert.pem" -name "$name" -out "$p12" -passout "pass:$pass"
security add-generic-password -U -a thuminal -s thuminal-codesign-p12 -w "$pass"
security import "$p12" -k "$HOME/Library/Keychains/login.keychain-db" -P "$pass" -T /usr/bin/codesign
echo "만듦: $name (키체인), $p12"
