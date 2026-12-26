# Custom hosts: one way to set them up

Each tool in Millryte always works at its own address, such as `http://floor.localhost:4777`. In **Settings…** you can give it one more
name. Millryte then tells the tool to accept that name, and opens it with `https://`. **The rest is up to you.** Any way is fine that
brings `https://<your name>` to the tool's port on this Mac.

This page shows one, with [Caddy](https://caddyserver.com) and made-up names. **It is an example that we have not tried.** It follows
Caddy's documentation.

| Step | What it does |
|---|---|
| 1. A name | Your browser finds this Mac under the name |
| 2. A proxy with a certificate | Answers at port 443 with `https`, and passes everything on to the tool |
| 3. Settings in Millryte | The tool accepts the name, and Open uses it |

**Step 1 alone is not enough.** Millryte opens a custom host with `https` and without a port, and the tools themselves speak only `http`.

## 1. The names

Add a line to `/etc/hosts`:

```
127.0.0.1  desk.example.test review.example.test floor.example.test rules.example.test
```

Choose names that nobody else uses. Names that end in `.test` are never given out on the internet.

## 2. The proxy

Install Caddy, and write this into a file called `Caddyfile`:

```
{
	auto_https disable_redirects
	default_bind 127.0.0.1
}

desk.example.test {
	tls internal
	reverse_proxy 127.0.0.1:7341
}

review.example.test {
	tls internal
	reverse_proxy 127.0.0.1:7777
}

floor.example.test {
	tls internal
	reverse_proxy 127.0.0.1:4777
}

rules.example.test {
	tls internal
	reverse_proxy 127.0.0.1:4778
}
```

Run `caddy run` in that folder. `tls internal` makes the certificates on your Mac. At its first start Caddy asks for your password, to
add its own authority to the certificates that your Mac trusts. `caddy untrust` takes it out again.

**Keep `127.0.0.1` in it.** Reading a page needs no sign-in, so whoever can reach the proxy can read what is on the pages. With this
line, only programs on this Mac can.

**With another proxy**, two things matter: it has to pass on the `Host` as the browser sent it, as Caddy does, and to listen only where you want it
to.

## 3. Settings

Click Millryte in the menu bar, then **Settings…**, and enter the names without `https://`. Save restarts the tools you changed, at
once. You then sign in again: click the tool in the menu.

## If it does not work

| You see | Look at |
|---|---|
| The browser does not find the server | Step 1. `ping floor.example.test` has to show `127.0.0.1` |
| It cannot connect | Step 2: the proxy does not run |
| A warning about the certificate | Run `caddy trust` while Caddy runs, then start the browser again |
| `502` | The tool does not run, or the port in the `Caddyfile` is another one. Settings shows each port |
| The tool refuses the address | Step 3: the name in Settings is not the one in the address bar |

The tool's `localhost` address works all the while.
