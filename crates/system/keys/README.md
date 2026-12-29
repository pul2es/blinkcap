`update.pub` in this folder is the public key that updates are checked with. While it is missing or
empty, the program is built without updates.

`rsign generate -E -W -p update.pub -s <a place outside of the repository>` makes the pair; `-E` is the kind of key the program knows. The secret key
never goes into the repository. If it is lost, installed copies cannot be updated any more.
