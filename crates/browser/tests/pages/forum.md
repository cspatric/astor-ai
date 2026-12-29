# [How do I split a string once?](http://site.example/t/1201)

[ferris](http://site.example/u/ferris) 2 Dec 2026

I have `key=a=b` and I want `key` and `a=b`. This gives three parts:

```rust
let parts: Vec<_> = line.split('=').collect();
```

3 likes

[crab](http://site.example/u/crab) 2 Dec 2026

> I want `key` and `a=b`.

That is [`split_once`](https://doc.example/std/str):

```rust
if let Some((key, value)) = line.split_once('=') {
    // "key", and then "a=b"
}
```

It takes the first one. For the last there is `rsplit_once`.

12 likes
