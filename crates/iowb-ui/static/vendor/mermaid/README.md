# Mermaid preview runtime

`mermaid.min.js` is the unmodified browser bundle from the MIT-licensed
`mermaid@11.17.2` npm package. Its license is included in `LICENSE`.

The package tarball SHA-512 integrity is:

```
sha512-V6K3C8EBdEsPFZXSKMJe6ppQOENxuHARr9GvHX4hh47lAbhMRD9qf4oEK7LoaRQxULMa80/qt5gHO73aCleBBg==
```

Android packages this directory as local assets. The mobile web client caches
the runtime for offline previews. Diagrams run with strict Mermaid security;
the web client additionally isolates them in sandboxed frames. Invalid diagrams
show an error and retain their source instead of displaying an empty preview.
