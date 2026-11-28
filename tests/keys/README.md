Fixtures for `tests/ssh.rs`. Both keys were generated locally with `ssh-keygen`,
are not used anywhere else, and grant no access: they exist only so the in-process
russh server can present a host key and accept a publickey login.

`test_user_encrypted` is an ed25519 key whose passphrase is `neoterm-pass`
(`ssh-keygen -t ed25519 -N neoterm-pass`), used only to exercise `Auth::KeyFile`'s
passphrase path.
