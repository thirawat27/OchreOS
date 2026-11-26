#!/bin/sh
# Create a throw-away PKI for testing HTTPS in Ochre (see tests/tls/README in docs/ARCHITECTURE.md):
#
#   ca.pem               "Ochre Test CA" (RSA 2048) - copy to /home/certs/ in the guest to trust it
#   good-ec.pem/.key     ECDSA P-256 leaf for 10.0.2.2, 127.0.0.1 and ochre-test.local, signed by the CA
#   good-rsa.pem/.key    RSA 2048 leaf for the same names, signed by the CA
#   wrongname.pem/.key   leaf for other.example only, signed by the CA (name mismatch)
#   expired.pem/.key     leaf for 10.0.2.2 that expired in 2020, signed by the CA
#   selfsigned.pem/.key  self-signed leaf for 10.0.2.2 (not trusted)
#
# Usage: tests/tls/make-certs.sh <output dir>
set -eu
out=${1:?usage: make-certs.sh <output dir>}
mkdir -p "$out"
cd "$out"

san="subjectAltName=IP:10.0.2.2,IP:127.0.0.1,DNS:ochre-test.local"
ext="basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth"

openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 3650 -subj "/O=Ochre/CN=Ochre Test CA" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null

leaf() { # name keyalg san
    openssl req -new -newkey "$2" -nodes -keyout "$1.key" -out "$1.csr" -subj "/O=Ochre/CN=$1" 2>/dev/null
    printf '%s\n%s\n' "$ext" "$3" > "$1.ext"
    openssl x509 -req -in "$1.csr" -CA ca.pem -CAkey ca.key -CAcreateserial -days 825 -sha256 -extfile "$1.ext" -out "$1.pem" 2>/dev/null
}
openssl ecparam -name prime256v1 > ec.param
leaf good-ec ec:ec.param "$san"
leaf good-rsa rsa:2048 "$san"
leaf wrongname rsa:2048 "subjectAltName=DNS:other.example"

# Expired: issued with explicit dates through `openssl ca`.
mkdir -p db
: > db/index.txt
echo 1000 > db/serial
cat > ca.cnf <<EOF
[ca]
default_ca = test
[test]
dir = db
database = db/index.txt
serial = db/serial
new_certs_dir = db
default_md = sha256
policy = any
copy_extensions = none
[any]
organizationName = optional
commonName = supplied
[leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = IP:10.0.2.2,IP:127.0.0.1,DNS:ochre-test.local
EOF
openssl req -new -newkey rsa:2048 -nodes -keyout expired.key -out expired.csr -subj "/O=Ochre/CN=expired" 2>/dev/null
openssl ca -batch -config ca.cnf -cert ca.pem -keyfile ca.key -extensions leaf \
    -startdate 20190101000000Z -enddate 20200101000000Z -in expired.csr -out expired.pem 2>/dev/null

openssl req -x509 -newkey rsa:2048 -nodes -keyout selfsigned.key -out selfsigned.pem -days 825 -subj "/O=Ochre/CN=selfsigned" \
    -addext "$san" 2>/dev/null

rm -f ./*.csr ./*.ext ./*.srl ec.param
echo "test PKI written to $out"
