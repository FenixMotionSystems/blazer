# Throwaway TLS material for one test

`cert.der`, `ca.der` and `key.der` belong to a self-signed pair generated for
`remote_link`'s test: `CN=localhost`, issued by `CN=Blazer Test CA`, valid for a
hundred years so the test never fails on a date. The test spins up a real TLS
server on `127.0.0.1` and checks the request the remote link presents, which is
why it needs a certificate nobody's trust store knows.

`key.der` is that pair's private key. It signs nothing but that loopback
socket, in a test process, and it is not — and must never become — the key of
anything real. Nothing outside `#[cfg(test)]` reads any of these files: the
only reader is `src/remote_link.rs`, inside its test module.

Regenerating the pair (any tool that emits DER works) needs no other change:
the paths are the contract, not the bytes.

```sh
openssl req -x509 -newkey rsa:2048 -nodes -days 36500 \
  -subj "/CN=Blazer Test CA" -keyout ca.key.pem -out ca.pem
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
  -keyout key.pem -out cert.csr
openssl x509 -req -in cert.csr -CA ca.pem -CAkey ca.key.pem -CAcreateserial \
  -days 36500 -out cert.pem
openssl x509 -in cert.pem -outform der -out cert.der
openssl x509 -in ca.pem -outform der -out ca.der
openssl pkcs8 -topk8 -nocrypt -in key.pem -outform der -out key.der
```
