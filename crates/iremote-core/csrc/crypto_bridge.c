#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <ctype.h>
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#endif
#include <openssl/evp.h>
#include <openssl/rand.h>

// Minimal OpenSSL 3.x declarations for X.509 / BIO / PEM / SSL (matching libcrypto-3-x64.dll & libssl-3-x64.dll 3.6.5)
typedef struct bio_st BIO;
typedef struct bio_method_st BIO_METHOD;
typedef struct x509_st X509;
typedef struct X509_name_st X509_NAME;
typedef struct asn1_string_st ASN1_INTEGER;
typedef struct asn1_string_st ASN1_TIME;
typedef struct asn1_string_st ASN1_BIT_STRING;
typedef struct X509_algor_st X509_ALGOR;
typedef struct ssl_method_st SSL_METHOD;
typedef struct ssl_ctx_st SSL_CTX;
typedef struct ssl_st SSL;

extern const SSL_METHOD *TLS_client_method(void);
extern SSL_CTX *SSL_CTX_new(const SSL_METHOD *meth);
extern void SSL_CTX_free(SSL_CTX *ctx);
extern int SSL_CTX_use_certificate(SSL_CTX *ctx, X509 *x);
extern int SSL_CTX_use_PrivateKey(SSL_CTX *ctx, EVP_PKEY *pkey);
extern void SSL_CTX_set_verify(SSL_CTX *ctx, int mode, void *callback);
extern SSL *SSL_new(SSL_CTX *ctx);
extern void SSL_free(SSL *ssl);
extern int SSL_set_fd(SSL *s, int fd);
extern int SSL_connect(SSL *ssl);
extern int SSL_write(SSL *ssl, const void *buf, int num);
extern int SSL_read(SSL *ssl, void *buf, int num);
extern int SSL_shutdown(SSL *s);
extern int SSL_get_error(const SSL *s, int ret_code);
#define SSL_ERROR_SSL 1
#define SSL_ERROR_SYSCALL 5
#define SSL_ERROR_ZERO_RETURN 6

#define MBSTRING_ASC 0x1001

extern const BIO_METHOD *BIO_s_mem(void);
extern BIO *BIO_new(const BIO_METHOD *type);
extern BIO *BIO_new_mem_buf(const void *buf, int len);
extern int BIO_free(BIO *a);
extern long BIO_ctrl(BIO *bp, int cmd, long larg, void *parg);
#define BIO_CTRL_INFO 3

extern X509 *X509_new(void);
extern void X509_free(X509 *a);
extern int X509_set_version(X509 *x, long version);
extern ASN1_INTEGER *X509_get_serialNumber(X509 *x);
extern int ASN1_INTEGER_set_uint64(ASN1_INTEGER *a, uint64_t r);
extern ASN1_TIME *X509_getm_notBefore(const X509 *x);
extern ASN1_TIME *X509_getm_notAfter(const X509 *x);
extern ASN1_TIME *X509_gmtime_adj(ASN1_TIME *s, long adj);
extern int ASN1_TIME_set_string(ASN1_TIME *s, const char *str);
extern int X509_set_pubkey(X509 *x, EVP_PKEY *pkey);
extern EVP_PKEY *X509_get_pubkey(X509 *x);
extern X509_NAME *X509_get_subject_name(const X509 *a);
extern int X509_NAME_add_entry_by_txt(X509_NAME *name, const char *field, int type,
                                      const unsigned char *bytes, int len, int loc, int set);
extern int X509_set_issuer_name(X509 *x, const X509_NAME *name);
extern int X509_sign(X509 *x, EVP_PKEY *pkey, const EVP_MD *md);
extern void X509_get0_signature(const ASN1_BIT_STRING **psig, const X509_ALGOR **palg, const X509 *x);
extern const unsigned char *ASN1_STRING_get0_data(const void *x);
extern int ASN1_STRING_length(const void *x);

extern int PEM_write_bio_X509(BIO *bp, X509 *x);
extern int PEM_write_bio_PKCS8PrivateKey(BIO *bp, EVP_PKEY *x, const EVP_CIPHER *enc,
                                         char *kstr, int klen, void *cb, void *u);
extern X509 *PEM_read_bio_X509(BIO *bp, X509 **x, void *cb, void *u);
extern EVP_PKEY *PEM_read_bio_PrivateKey(BIO *bp, EVP_PKEY **x, void *cb, void *u);

static int bio_to_buf(BIO *bio, unsigned char *out, int *out_len) {
    char *ptr = NULL;
    long n = BIO_ctrl(bio, BIO_CTRL_INFO, 0, &ptr);
    if (n <= 0 || !ptr || n > *out_len) {
        return -1;
    }
    memcpy(out, ptr, (size_t)n);
    *out_len = (int)n;
    return 0;
}

// Generate RSA-2048 private key (PKCS#8 PEM) + self-signed X.509 v3 certificate (PEM) for iRemote Client.
int ir_generate_client_identity(unsigned char *cert_out, int *cert_len,
                                unsigned char *key_out, int *key_len) {
    EVP_PKEY *pkey = EVP_PKEY_Q_keygen(NULL, NULL, "RSA", (size_t)2048);
    if (!pkey) return -1;

    X509 *x509 = X509_new();
    if (!x509) {
        EVP_PKEY_free(pkey);
        return -2;
    }

    X509_set_version(x509, 2); // X.509 v3
    // Use unique random 63-bit serial & fixed clock-skew-proof UTC validity window (2020..2045)
    // so Windows clients never trigger Sunshine X509_V_ERR_CERT_NOT_YET_VALID or serial collisions.
    uint64_t serial = 1;
    if (RAND_bytes((unsigned char *)&serial, (int)sizeof(serial)) == 1) {
        serial &= 0x7FFFFFFFFFFFFFFFULL;
        if (serial == 0) serial = 1;
    }
    ASN1_INTEGER_set_uint64(X509_get_serialNumber(x509), serial);
    if (ASN1_TIME_set_string(X509_getm_notBefore(x509), "200101000000Z") != 1) {
        X509_gmtime_adj(X509_getm_notBefore(x509), -86400L * 365L);
    }
    if (ASN1_TIME_set_string(X509_getm_notAfter(x509), "450101000000Z") != 1) {
        X509_gmtime_adj(X509_getm_notAfter(x509), 60L * 60L * 24L * 365L * 20L);
    }
    X509_set_pubkey(x509, pkey);

    X509_NAME *name = X509_get_subject_name(x509);
    X509_NAME_add_entry_by_txt(name, "CN", MBSTRING_ASC, (const unsigned char *)"iRemote", -1, -1, 0);
    X509_set_issuer_name(x509, name);

    if (X509_sign(x509, pkey, EVP_sha256()) <= 0) {
        X509_free(x509);
        EVP_PKEY_free(pkey);
        return -3;
    }

    BIO *cert_bio = BIO_new(BIO_s_mem());
    BIO *key_bio = BIO_new(BIO_s_mem());
    int rc = -4;
    if (cert_bio && key_bio
        && PEM_write_bio_X509(cert_bio, x509) == 1
        && PEM_write_bio_PKCS8PrivateKey(key_bio, pkey, NULL, NULL, 0, NULL, NULL) == 1) {
        if (bio_to_buf(cert_bio, cert_out, cert_len) == 0 && bio_to_buf(key_bio, key_out, key_len) == 0) {
            rc = 0;
        }
    }

    if (cert_bio) BIO_free(cert_bio);
    if (key_bio) BIO_free(key_bio);
    X509_free(x509);
    EVP_PKEY_free(pkey);
    return rc;
}

// Extract raw X.509 signature bytes from a PEM certificate (used in Sunshine pairing phase 2/3).
int ir_extract_cert_signature(const unsigned char *cert_pem, int cert_pem_len,
                              unsigned char *sig_out, int *sig_len) {
    BIO *bio = BIO_new_mem_buf(cert_pem, cert_pem_len);
    if (!bio) return -1;
    X509 *x509 = PEM_read_bio_X509(bio, NULL, NULL, NULL);
    BIO_free(bio);
    if (!x509) return -2;

    const ASN1_BIT_STRING *sig = NULL;
    const X509_ALGOR *alg = NULL;
    X509_get0_signature(&sig, &alg, x509);
    int rc = -3;
    if (sig) {
        int len = ASN1_STRING_length(sig);
        const unsigned char *data = ASN1_STRING_get0_data((const void *)sig);
        if (data && len > 0 && len <= *sig_len) {
            memcpy(sig_out, data, (size_t)len);
            *sig_len = len;
            rc = 0;
        }
    }
    X509_free(x509);
    return rc;
}

// Sign arbitrary payload with RSA-SHA256 using PKCS#8 private key PEM.
int ir_rsa_sign_sha256(const unsigned char *key_pem, int key_pem_len,
                       const unsigned char *data, int data_len,
                       unsigned char *sig_out, int *sig_len) {
    BIO *bio = BIO_new_mem_buf(key_pem, key_pem_len);
    if (!bio) return -1;
    EVP_PKEY *pkey = PEM_read_bio_PrivateKey(bio, NULL, NULL, NULL);
    BIO_free(bio);
    if (!pkey) return -2;

    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    int rc = -3;
    if (ctx) {
        size_t slen = (size_t)(*sig_len);
        if (EVP_DigestSignInit(ctx, NULL, EVP_sha256(), NULL, pkey) == 1
            && EVP_DigestSignUpdate(ctx, data, (size_t)data_len) == 1
            && EVP_DigestSignFinal(ctx, sig_out, &slen) == 1) {
            *sig_len = (int)slen;
            rc = 0;
        }
        EVP_MD_CTX_free(ctx);
    }
    EVP_PKEY_free(pkey);
    return rc;
}

// Verify RSA-SHA256 signature using peer X.509 certificate PEM.
int ir_rsa_verify_sha256(const unsigned char *cert_pem, int cert_pem_len,
                         const unsigned char *data, int data_len,
                         const unsigned char *sig, int sig_len) {
    BIO *bio = BIO_new_mem_buf(cert_pem, cert_pem_len);
    if (!bio) return -1;
    X509 *x509 = PEM_read_bio_X509(bio, NULL, NULL, NULL);
    BIO_free(bio);
    if (!x509) return -2;

    EVP_PKEY *pkey = X509_get_pubkey(x509);
    X509_free(x509);
    if (!pkey) return -3;

    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    int rc = -4;
    if (ctx) {
        if (EVP_DigestVerifyInit(ctx, NULL, EVP_sha256(), NULL, pkey) == 1
            && EVP_DigestVerifyUpdate(ctx, data, (size_t)data_len) == 1
            && EVP_DigestVerifyFinal(ctx, sig, (size_t)sig_len) == 1) {
            rc = 0;
        }
        EVP_MD_CTX_free(ctx);
    }
    EVP_PKEY_free(pkey);
    return rc;
}

// AES-128-ECB encrypt/decrypt (no padding; len must be multiple of 16 bytes).
int ir_aes128_ecb_crypt(int encrypt, const unsigned char *key16,
                        const unsigned char *input, int len,
                        unsigned char *output) {
    if (len <= 0 || (len % 16) != 0) return -1;
    EVP_CIPHER_CTX *ctx = EVP_CIPHER_CTX_new();
    if (!ctx) return -2;
    int rc = -3;
    int outl = 0, outl2 = 0;
    if (encrypt) {
        if (EVP_EncryptInit_ex(ctx, EVP_aes_128_ecb(), NULL, key16, NULL) == 1
            && EVP_CIPHER_CTX_set_padding(ctx, 0) == 1
            && EVP_EncryptUpdate(ctx, output, &outl, input, len) == 1
            && EVP_EncryptFinal_ex(ctx, output + outl, &outl2) == 1) {
            rc = 0;
        }
    } else {
        if (EVP_DecryptInit_ex(ctx, EVP_aes_128_ecb(), NULL, key16, NULL) == 1
            && EVP_CIPHER_CTX_set_padding(ctx, 0) == 1
            && EVP_DecryptUpdate(ctx, output, &outl, input, len) == 1
            && EVP_DecryptFinal_ex(ctx, output + outl, &outl2) == 1) {
            rc = 0;
        }
    }
    EVP_CIPHER_CTX_free(ctx);
    return rc;
}

static int ci_strstr(const char *hay, size_t hay_len, const char *needle) {
    size_t nlen = strlen(needle);
    if (nlen == 0 || hay_len < nlen) return 0;
    for (size_t i = 0; i + nlen <= hay_len; i++) {
        size_t j = 0;
        while (j < nlen && tolower((unsigned char)hay[i + j]) == tolower((unsigned char)needle[j])) {
            j++;
        }
        if (j == nlen) return 1;
    }
    return 0;
}

static size_t decode_chunked_body(const unsigned char *in, size_t in_len, unsigned char *out, size_t out_cap) {
    size_t pos = 0, written = 0;
    while (pos < in_len) {
        size_t line_end = pos;
        while (line_end + 1 < in_len && !(in[line_end] == '\r' && in[line_end + 1] == '\n')) {
            line_end++;
        }
        if (line_end + 1 >= in_len) break;
        char size_buf[32];
        size_t slen = line_end - pos;
        if (slen >= sizeof(size_buf)) slen = sizeof(size_buf) - 1;
        memcpy(size_buf, in + pos, slen);
        size_buf[slen] = '\0';
        char *semi = strchr(size_buf, ';');
        if (semi) *semi = '\0';
        char *endp = NULL;
        unsigned long long parsed = strtoull(size_buf, &endp, 16);
        if (endp == size_buf) break;
        size_t chunk_sz = (size_t)parsed;
        pos = line_end + 2;
        if (chunk_sz == 0) break;
        if (chunk_sz > in_len - pos) chunk_sz = in_len - pos;
        size_t to_copy = chunk_sz;
        if (to_copy > out_cap - written) to_copy = out_cap - written;
        if (to_copy > 0) {
            memcpy(out + written, in + pos, to_copy);
            written += to_copy;
        }
        pos += chunk_sz;
        if (pos + 1 < in_len && in[pos] == '\r' && in[pos + 1] == '\n') {
            pos += 2;
        }
    }
    return written;
}

// Perform an HTTPS GET with OpenSSL 3.x mTLS (client cert + private key PEM, skip server CA check).
// Sunshine's port 47984 uses OpenSSL TLS; using native libssl avoids rustls InternalError alerts.
// Returns HTTP status code (>= 100) on success, or negative error code on failure.
int ir_https_get_mtls(const char *host, uint16_t port, const char *path_and_query,
                      const unsigned char *cert_pem, int cert_len,
                      const unsigned char *key_pem, int key_len,
                      unsigned char *body_out, int *body_len, int timeout_ms) {
#ifdef _WIN32
    int ret = -1;
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return -1;

    X509 *cert = NULL;
    EVP_PKEY *pkey = NULL;
    SSL_CTX *ctx = NULL;
    struct addrinfo *res = NULL;
    SOCKET sock = INVALID_SOCKET;
    SSL *ssl = NULL;
    char *req = NULL;
    unsigned char *buf = NULL;

    if (!host || !path_and_query || !cert_pem || cert_len <= 0 || !key_pem || key_len <= 0 || !body_out || !body_len || *body_len <= 0) {
        ret = -2;
        goto cleanup;
    }

    {
        BIO *cbio = BIO_new_mem_buf(cert_pem, cert_len);
        BIO *kbio = BIO_new_mem_buf(key_pem, key_len);
        cert = cbio ? PEM_read_bio_X509(cbio, NULL, NULL, NULL) : NULL;
        pkey = kbio ? PEM_read_bio_PrivateKey(kbio, NULL, NULL, NULL) : NULL;
        if (cbio) BIO_free(cbio);
        if (kbio) BIO_free(kbio);
    }
    if (!cert || !pkey) {
        ret = -3;
        goto cleanup;
    }

    ctx = SSL_CTX_new(TLS_client_method());
    if (!ctx) {
        ret = -4;
        goto cleanup;
    }
    SSL_CTX_set_verify(ctx, 0, NULL);
    int cert_ok = SSL_CTX_use_certificate(ctx, cert) == 1 && SSL_CTX_use_PrivateKey(ctx, pkey) == 1;
    X509_free(cert); cert = NULL;
    EVP_PKEY_free(pkey); pkey = NULL;
    if (!cert_ok) {
        ret = -5;
        goto cleanup;
    }

    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    char port_str[16];
    snprintf(port_str, sizeof(port_str), "%u", (unsigned)port);
    if (getaddrinfo(host, port_str, &hints, &res) != 0 || !res) {
        ret = -6;
        goto cleanup;
    }

    int eff_timeout_ms = (timeout_ms > 0) ? timeout_ms : 15000;
    for (struct addrinfo *p = res; p != NULL; p = p->ai_next) {
        sock = socket(p->ai_family, p->ai_socktype, p->ai_protocol);
        if (sock == INVALID_SOCKET) continue;

        // Non-blocking connect bounded strictly by eff_timeout_ms via select()
        u_long nb = 1;
        ioctlsocket(sock, FIONBIO, &nb);
        int crc = connect(sock, p->ai_addr, (int)p->ai_addrlen);
        bool connected = (crc == 0);
        if (!connected && WSAGetLastError() == WSAEWOULDBLOCK) {
            fd_set wfds, efds;
            FD_ZERO(&wfds);
            FD_ZERO(&efds);
            FD_SET(sock, &wfds);
            FD_SET(sock, &efds);
            struct timeval tv_sel;
            tv_sel.tv_sec = eff_timeout_ms / 1000;
            tv_sel.tv_usec = (eff_timeout_ms % 1000) * 1000;
            int sel = select(0, NULL, &wfds, &efds, &tv_sel);
            if (sel > 0 && FD_ISSET(sock, &wfds)) {
                int so_err = 0;
                int so_len = (int)sizeof(so_err);
                if (getsockopt(sock, SOL_SOCKET, SO_ERROR, (char *)&so_err, &so_len) == 0 && so_err == 0) {
                    connected = true;
                }
            }
        }
        if (connected) {
            nb = 0;
            ioctlsocket(sock, FIONBIO, &nb);
            DWORD tv = (DWORD)eff_timeout_ms;
            setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, (const char *)&tv, sizeof(tv));
            setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, (const char *)&tv, sizeof(tv));
            break;
        }
        closesocket(sock);
        sock = INVALID_SOCKET;
    }
    freeaddrinfo(res);
    res = NULL;
    if (sock == INVALID_SOCKET) {
        ret = -7;
        goto cleanup;
    }

    ssl = SSL_new(ctx);
    if (!ssl) {
        ret = -8;
        goto cleanup;
    }
    if (SSL_set_fd(ssl, (int)sock) != 1) {
        ret = -8;
        goto cleanup;
    }

    bool ssl_connected = false;
    if (SSL_connect(ssl) != 1) {
        ret = -9;
        goto cleanup;
    }
    ssl_connected = true;

#ifndef IREMOTE_CORE_VERSION
#define IREMOTE_CORE_VERSION "0.0.10"
#endif
    bool is_ipv6 = (strchr(host, ':') != NULL);
    size_t req_cap = strlen(host) + strlen(path_and_query) + 140;
    req = (char *)malloc(req_cap);
    if (!req) {
        ret = -10;
        goto cleanup;
    }
    int req_len = is_ipv6
        ? snprintf(req, req_cap,
            "GET %s HTTP/1.1\r\nHost: [%s]:%u\r\nUser-Agent: iRemote/" IREMOTE_CORE_VERSION "\r\nConnection: close\r\n\r\n",
            path_and_query, host, (unsigned)port)
        : snprintf(req, req_cap,
            "GET %s HTTP/1.1\r\nHost: %s:%u\r\nUser-Agent: iRemote/" IREMOTE_CORE_VERSION "\r\nConnection: close\r\n\r\n",
            path_and_query, host, (unsigned)port);
    if (req_len < 0 || (size_t)req_len >= req_cap) {
        ret = -10;
        goto cleanup;
    }

    int sent = 0;
    while (sent < req_len) {
        int n = SSL_write(ssl, req + sent, req_len - sent);
        if (n <= 0) {
            ret = -11;
            goto cleanup;
        }
        sent += n;
    }
    free(req);
    req = NULL;

    size_t cap = 65536;
    size_t len = 0;
    buf = (unsigned char *)malloc(cap + 1);
    if (!buf) {
        ret = -12;
        goto cleanup;
    }
    bool read_err = false;
    for (;;) {
        if (len + 8192 > cap) {
            if (cap >= 4 * 1024 * 1024) {
                read_err = true;
                break;
            }
            cap *= 2;
            unsigned char *nbuf = (unsigned char *)realloc(buf, cap + 1);
            if (!nbuf) {
                read_err = true;
                break;
            }
            buf = nbuf;
        }
        int n = SSL_read(ssl, buf + len, (int)(cap - len));
        if (n > 0) {
            len += (size_t)n;
            continue;
        }
        int ssl_err = SSL_get_error(ssl, n);
        if (ssl_err == SSL_ERROR_ZERO_RETURN || (n == 0 && ssl_err == SSL_ERROR_SYSCALL && WSAGetLastError() == 0)) {
            break;
        }
        // Only accept abrupt TLS close without close_notify when a complete XML </root> response arrived.
        if (len < 12 || ssl_err == SSL_ERROR_SYSCALL || ssl_err == SSL_ERROR_SSL) {
            buf[len] = '\0';
            if (len < 12 || !strstr((const char *)buf, "</root>")) {
                read_err = true;
            }
        }
        break;
    }
    buf[len] = '\0';

    SSL_shutdown(ssl);
    ssl_connected = false;
    SSL_free(ssl); ssl = NULL;
    closesocket(sock); sock = INVALID_SOCKET;
    SSL_CTX_free(ctx); ctx = NULL;

    if (read_err || len < 12) {
        ret = -13;
        goto cleanup;
    }

    int status_code = 0;
    const char *sp = (const char *)memchr(buf, ' ', len < 32 ? len : 32);
    if (sp && (size_t)(sp - (const char *)buf) + 1 < len) {
        status_code = atoi(sp + 1);
    }
    if (status_code <= 0) {
        ret = -14;
        goto cleanup;
    }

    size_t hdr_end = 0;
    for (size_t i = 0; i + 3 < len; i++) {
        if (buf[i] == '\r' && buf[i + 1] == '\n' && buf[i + 2] == '\r' && buf[i + 3] == '\n') {
            hdr_end = i + 4;
            break;
        }
    }
    if (hdr_end == 0) {
        ret = -15;
        goto cleanup;
    }

    const unsigned char *raw_body = buf + hdr_end;
    size_t raw_body_len = len - hdr_end;
    int is_chunked = ci_strstr((const char *)buf, hdr_end, "transfer-encoding: chunked")
        || ci_strstr((const char *)buf, hdr_end, "transfer-encoding:chunked");
    size_t out_cap = (size_t)(*body_len);
    size_t final_len = 0;
    if (is_chunked) {
        final_len = decode_chunked_body(raw_body, raw_body_len, body_out, out_cap);
    } else {
        final_len = raw_body_len < out_cap ? raw_body_len : out_cap;
        if (final_len > 0) {
            memcpy(body_out, raw_body, final_len);
        }
    }
    *body_len = (int)final_len;
    ret = status_code;

cleanup:
    if (req) free(req);
    if (buf) free(buf);
    if (ssl) {
        if (ssl_connected) {
            SSL_shutdown(ssl);
        }
        SSL_free(ssl);
    }
    if (sock != INVALID_SOCKET) closesocket(sock);
    if (res) freeaddrinfo(res);
    if (ctx) SSL_CTX_free(ctx);
    if (cert) X509_free(cert);
    if (pkey) EVP_PKEY_free(pkey);
    WSACleanup();
    return ret;
#else
    (void)host; (void)port; (void)path_and_query;
    (void)cert_pem; (void)cert_len; (void)key_pem; (void)key_len;
    (void)body_out; (void)body_len; (void)timeout_ms;
    return -99;
#endif
}
