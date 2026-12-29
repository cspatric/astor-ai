# retry

Calls a function again when it fails. See also [timeout](http://site.example/2.4/timeout.html).

## Arguments

| Name | Type | Meaning |
| --- | --- | --- |
| `times` | int | How many times · 3 without it |
| `wait` | float \| None | Seconds between them. 2^n without it |

## Example

```python
def job():
    return download()
retry(job, times=3)
```

- Raises
  The last error, when no call works.
- Added in
  Version 2.1

3. Third
4. Fourth
   - Nested
