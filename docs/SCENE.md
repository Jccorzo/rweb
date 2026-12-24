# The written form of a scene

This document describes a 3D scene as bytes: a camera, lights, models by their address, a
background and a shader canvas. It is precise enough to write an encoder or a reader in another
language. The reference implementation is `rweb::scene::wire` (`crates/rweb-sdk`), and
`sdk/typescript/src/scene.ts` is a second one; the vectors in
`crates/rweb-protocol/vectors/scene.json` are the test every implementation must pass. Where this
document and the code disagree, that is a bug in one of them.

**Where rweb uses it.** A page that returns a scene reaches the browser as data, in a frame
stream. A `SCENE_DESC_ZSTD` or `SCENE_DESC` frame carries one scene in this form
([`PROTOCOL.md`](PROTOCOL.md), sections 4.9 and 4.11), to a client that said it reads it with
`scene=1` in its `Accept` (section 1 there). A page's author never sees the form: the SDK's
`Scene3dDesc` and its builders are the same with it and without it, and in TypeScript a page's scene is
an object with the names of this document ([`sdk/typescript`](../sdk/typescript/README.md)). What the
browser draws of a scene is in [`THREE_D.md`](THREE_D.md).

**What is never in it.** A mesh, a texture or a buffer. A model is the address of its glTF binary
(`.glb`), which the browser fetches from the page's own origin under its own limits.

Conventions: a reader treats all input as hostile. Every length is checked against the bytes that
remain and against its limit before anything is allocated, and every failure is an error with a
name and a byte offset (section 6), never a guess and never a part of a scene. A writer refuses
what a reader would refuse, with the same names.

## 1. What a scene says

Units: meters for positions and distances, degrees for angles, linear RGB in 0 to 1 for colors.
The coordinate system is right-handed with +Y up, as in glTF. A rotation is a quaternion
`x, y, z, w`.

A scene has exactly one camera, any number of lights and models up to the limits (section 5), at
most one background and at most one shader canvas. Lights and models keep their order. Without a
background the surface is transparent and shows what is behind it. The shader canvas is drawn
over the whole surface, behind the models.

## 2. Bytes

### Integers

Versions, tags, lengths and the kind of a light are unsigned 32-bit integers in unsigned LEB128:
seven bits per byte, least significant group first, the high bit of each byte set when another
byte follows. Each value has exactly one accepted encoding:

- at most five bytes, and the fifth byte is at most `0x0f` (no bits past 32, no continuation);
- the shortest form: an integer of more than one byte does not end in `0x00`.

`300` is `ac 02`. `0x80 0x00` (zero in two bytes) is `overlong_integer`; `0xff 0xff 0xff 0xff 0x1f`
is `integer_too_large`.

### Numbers

Every other number is an IEEE 754 binary32, four bytes, little-endian. It is finite: an infinity
or a NaN is `not_finite`. Zero is written as `00 00 00 00`: the bytes of negative zero
(`00 00 00 80`) are `negative_zero`, and a writer that has a negative zero writes zero.

A writer whose language has wider numbers rounds each to the nearest binary32 first (to even when
two are as near), and it is the rounded number that these rules are about: `1e39` rounds to an
infinity, so it is `not_finite`, and `1e-50` rounds to zero.

### Text

UTF-8, without a length of its own or a terminator: a text is the whole value of its field. U+FEFF
at the start of a text (`ef bb bf`) is a character like any other, which a reader keeps: it is no
byte order mark. Bytes that are not UTF-8 are `invalid_utf8`. A writer whose language has text that is
not Unicode (a lone surrogate) refuses it with the same name.

### Records and fields

The bytes of a scene are the version and then a sequence of **records**, to the end of the bytes:

```
version  integer      1
then, until the bytes end:
tag      integer
length   integer      at most the bytes left
payload  length bytes
```

The payload of every record but the background is a sequence of **fields**, to the end of the
payload, each of the same shape: `tag`, `length`, `value`.

- **Records are in ascending order of their tags.** Only lights and models may come more than
  once. A record after one with a higher tag is `records_out_of_order`; a second camera, background
  or shader canvas is `duplicate_record`.
- **Fields are in strictly ascending order of their tags** within their record. One that is out of
  order, or there twice, is `fields_out_of_order`.
- **The lowest bit of a tag says what a reader that does not know it does.** Odd: pass over the
  record or the field. Even: refuse the scene (`unknown_record`, `unknown_field`). A record with an
  odd tag may come more than once. Tag 0 is even and never given a meaning.
- **A field that is left out has the value the tables below give it.** A field without one is
  needed (`missing_field`). A reader also takes a field that says the value it would have had.

A value has exactly the shape its table says; any other is `bad_value`:

| Shape | Bytes |
|---|---|
| *n* numbers | 4 × *n* bytes |
| color | three numbers (red, green, blue), which is opaque, or four (alpha last, 1 is opaque). Each is from 0 to 1, or the color is `out_of_range`. |
| flag | one byte, `0x00` for no or `0x01` for yes |
| kind | an integer, the whole value |
| text | UTF-8 to the end of the value, at most as many bytes as section 5 says |

### The one encoding

A writer gives a scene one encoding, so equal scenes have equal bytes:

- the version is the lowest one that has everything the scene says (today always 1);
- lights and models are in the scene's order, and nothing is skipped or added;
- a field whose value is the one it has when it is left out is left out;
- a color whose alpha is 1 is three numbers;
- a model's scale that is the same on every axis is one number;
- a shader's parameters end with the last one that is not all zeros.

The scenes in the vectors have the bytes of this encoding. A reader does not ask for it: it takes
every scene the rules of this document allow.

## 3. Records

| Tag | Record | How many |
|---|---|---|
| 2 | camera | exactly one (`missing_camera`) |
| 4 | light | up to the limit |
| 6 | model | up to the limit |
| 8 | background | at most one |
| 10 | shader | at most one |

### Camera (2)

| Tag | Field | Value | When it is left out |
|---|---|---|---|
| 2 | `fov_y` | one number: the vertical field of view of a camera with perspective, in degrees; above 0 and below 180 | the camera has a `height` |
| 4 | `height` | one number: the visible height of a camera without perspective, in meters; above 0 | the camera has a `fov_y` |
| 6 | `clip` | two numbers: the distances of the near and the far plane; the near one above 0, the far one above the near one | 0.1, 1000 |
| 8 | `eye` | three numbers: where the camera is | 0, 0, 5 |
| 10 | `target` | three numbers: the point it looks at | 0, 0, 0 |
| 12 | `up` | three numbers, not all zero (`zero_vector`): which way is up, of any length (section 5) | 0, 1, 0 |
| 14 | `orbit` | 13 bytes: three numbers and a flag (below) | the user does not move the camera |

A camera has either `fov_y` or `height`: without both `fov_y` is a `missing_field`, and with both
`height` is a `misplaced_field`. An `eye` and a `target` that are the same point, whether written or
left out, are `eye_on_target`. An `up` along the line from one to the other is no error: the 3D view
picks another.

`orbit` lets the user turn the camera around its target and move it nearer and farther. Its three
numbers are the nearest and the farthest distance from the target (the nearest at least 0, the
farthest above 0 and at least the nearest, or it is `out_of_range`), then how many degrees a second
the camera turns around its target when nobody moves it, of either sign, 0 for none. Its flag says
whether the user may also move the target.

### Light (4)

| Tag | Field | Value | When it is left out |
|---|---|---|---|
| 2 | `kind` | kind: 1 ambient, 2 directional, 3 point, 4 spot; any other is `unknown_light` | needed |
| 4 | `color` | color | 1, 1, 1 (white) |
| 6 | `intensity` | one number, at least 0: lux for a directional light, candela for a point or a spot light, a factor for ambient light | needed |
| 8 | `position` | three numbers: where the light is | needed (point, spot) |
| 10 | `direction` | three numbers, not all zero (`zero_vector`): the way the light travels, of any length (section 5) | needed (directional, spot) |
| 12 | `range` | one number, at least 0: the distance in meters where the light has faded out, 0 for no such distance | 20 |
| 14 | `cone` | two numbers: the angles from the axis, in degrees, where the light starts to fall off and where it ends; the first at least 0, the second at least the first and at most 90 | needed (spot) |

Which fields a light has depends on its kind. Another one is a `misplaced_field`, though its value be
the one it has when it is left out:

| Kind | `position` | `direction` | `range` | `cone` |
|---|---|---|---|---|
| ambient | no | no | no | no |
| directional | no | needed | no | no |
| point | needed | no | yes | no |
| spot | needed | needed | yes | needed |

The alpha of a light's color is carried and changes nothing that is drawn.

### Model (6)

| Tag | Field | Value | When it is left out |
|---|---|---|---|
| 2 | `id` | text: the model's name in the scene, which a pick reports. It may be empty, and two models may have the same. | needed |
| 4 | `src` | text: the address of its `.glb` (section 4) | needed |
| 6 | `translation` | three numbers: where it is | 0, 0, 0 |
| 8 | `rotation` | four numbers, not all zero (`zero_vector`): a quaternion `x, y, z, w`, which the 3D view brings to length 1 (section 5) | 0, 0, 0, 1 |
| 10 | `scale` | one number for every axis, or three, one for each; of any sign | 1, 1, 1 |
| 12 | `pickable` | flag: whether a click on it is reported | no |
| 14 | `cast_shadows` | flag: whether it casts shadows (the 3D view draws none today) | yes |

### Background (8)

The payload is a color, without fields: the color of the surface where nothing is drawn.

### Shader (10)

| Tag | Field | Value | When it is left out |
|---|---|---|---|
| 2 | `source` | text: one WGSL `@fragment` function | needed |
| 4 | `params` | 4, 8, 12 or 16 numbers: the first one to four of the four vectors the shader reads as `rweb.params` | zeros; so are the vectors that are not there |

The form says nothing of what the source holds: a source is data until the gate for page shaders
has read it ([`THREE_D.md`](THREE_D.md)), and no shader reaches a graphics driver another way. A
source that the gate refuses is still a scene; the browser says why and draws the rest.

## 4. The address of a model

`src` is a path on the origin of the page, with its query if it has one, as the browser puts it
after the origin: `/models/chair.glb`. It must

- start with `/`, and not with `//`, which names another host;
- hold no backslash, no control character (U+0000 to U+001F, U+007F to U+009F) and no white space
  (U+0009 to U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000 to U+200A, U+2028, U+2029, U+202F,
  U+205F, U+3000);
- be at most as long as section 5 says (`too_long`).

Anything else is `bad_address`: another origin, a scheme (`https:`, `data:`, `file:`), a path relative
to the page's. There is no way to say in a scene that a model may come from elsewhere. The address
is not decoded or resolved: `..` and `%2e` are sent as they are, to the page's own server. The rule
is `rweb_protocol::url::is_origin_path`, and the browser checks an address with it again when it
fetches the file.

Characters outside ASCII, and `<`, `>`, `"` and the backtick, are written percent-encoded
(`/caf%C3%A9.glb`). An address that has them as they are, or that is longer than 8,192 bytes together
with the origin before it, is no error of the scene, but the browser may request no such address, and
says of that model that it did not load. A fragment (`#lid`) is not sent.

## 5. Limits

They are part of the form, the same for every writer and reader:

| Limit | Value | Error |
|---|---|---|
| bytes of a scene | 1,048,576 (1 MiB) | `scene_too_large` |
| lights, of all kinds | 64 | `too_many_lights` |
| models | 1,024 | `too_many_models` |
| bytes of a model's `id` | 1,024 | `too_long` |
| bytes of a model's `src` | 8,192 | `too_long` |
| bytes of a shader's `source` | 65,536 (64 KiB) | `too_long` |

The 3D view has bounds of its own: it draws every ambient light but only the first eight of the
others, holds some numbers within a range (a field of view within 1 to 179 degrees, an intensity up to
100,000) and has budgets for the files and the memory of a page. Nor can it use a direction of an
extreme length: it does not draw a light whose `direction` is shorter than about 1e-22 or longer than
about 1e19, takes +Y for such an `up`, and draws a model unturned whose `rotation` is shorter than one
millionth or longer than about 1e19. A writer does best with length 1. A scene within the limits is
one that can be read, not one that is drawn whole.

## 6. Errors

Every implementation refuses the same scenes with the same names. The offset is counted from the
first byte of the scene. A reader checks in this order and stops at the first error:

1. The number of bytes, then the version.
2. For each record: its tag, its length, whether its payload is there; its order, whether there may
   be another; whether its tag is known; then its payload.
3. For each field of a record: its tag, its length, whether its value is there; its order; whether its
   tag is known; then its value: its length, whether a text is UTF-8, then each number in turn,
   finite first and then not a negative zero, then a flag, then what the value may be.
4. After the last field of a record, the fields the record goes without or may not have, in the
   order of their tags; for a camera, `eye_on_target` last.
5. After the last record, the camera.

| Code | Offset | When |
|---|---|---|
| `unexpected_end` | where the next byte would be | the scene, a record's payload or a value ends inside an integer |
| `overlong_integer` | the integer's first byte | an integer in a longer form than it needs |
| `integer_too_large` | the integer's first byte | an integer past 32 bits or five bytes |
| `length_past_end` | the length's first byte | a record is longer than the bytes left, or a field than the rest of its record |
| `scene_too_large` | 0 | over the limit |
| `unsupported_version` | 0 | a version the reader does not know, 0 among them |
| `unknown_record` | the record's tag | an even tag that has no meaning |
| `records_out_of_order` | the record's tag | a tag below the one before it |
| `duplicate_record` | the record's tag | a second camera, background or shader canvas |
| `too_many_lights` | the record's tag | the first light over the limit |
| `too_many_models` | the record's tag | the first model over the limit |
| `missing_camera` | the end of the bytes | no camera |
| `unknown_field` | the field's tag | an even tag that has no meaning in its record |
| `fields_out_of_order` | the field's tag | a tag not above the one before it |
| `missing_field` | the record's tag | a field that is needed is not there |
| `misplaced_field` | the field's tag | a field that this kind of light, or this camera, does not have |
| `eye_on_target` | the record's tag | a camera at the point it looks at |
| `bad_value` | the value's first byte; for a flag that is neither 0 nor 1, that byte | a value that does not have its shape |
| `too_long` | the value's first byte | a text over its limit |
| `invalid_utf8` | the value's first byte | a text that is not UTF-8 |
| `not_finite` | the number's first byte | an infinity or a NaN |
| `negative_zero` | the number's first byte | the bytes of negative zero |
| `out_of_range` | the value's first byte | a number, a color, a clip, an orbit or a cone outside what its table says |
| `zero_vector` | the value's first byte | an `up`, a `direction` or a `rotation` of zeros |
| `unknown_light` | the value's first byte | a kind of light that has no meaning |
| `bad_address` | the value's first byte | a `src` that section 4 does not allow |

A writer refuses a scene whose encoding a reader would refuse, with the same code. It needs no
offset.

## 7. The vectors

`crates/rweb-protocol/vectors/scene.json` holds:

- `version` and `limits`, the numbers of section 5;
- `scenes`: each a `scene` and its one encoding, `bytes`, in hex. A writer gives those bytes for that
  scene, and a reader that scene for those bytes;
- `written`: each a `scene` with numbers that are no binary32, or with a zero below zero, and the
  `bytes` a writer gives it: it rounds a number, and gives a zero no sign, before it looks at it. What
  a reader gives for those bytes has the rounded numbers;
- `read`: `bytes` that a reader takes as `scene` though a writer gives it others;
- `taken`: `bytes` that a reader takes, each as much as one limit of section 5 allows. What scene they
  are is not said; a writer takes it too;
- `refused`: `bytes` that a reader refuses, with the `offset` and the `code` of section 6;
- `unwritten`: scenes that a writer refuses, with the `code`. Some have numbers that only break a rule
  once they are rounded.

Where a row has a `repeat`, its `bytes` follow the row's own as many `times` as it says.

A `scene` in the file says every value, also those that are left out of the bytes:

| Object | Members |
|---|---|
| scene | `camera`, `lights` and `models` (arrays), `background` (four numbers, or null), `shader` (or null) |
| camera | `fov_y` or `height`; `near`, `far`; `eye`, `target`, `up`; `orbit`: null, or `min`, `max`, `auto_rotate`, `pan` |
| light | `kind` (`"ambient"`, `"directional"`, `"point"`, `"spot"`), `color` (four numbers), `intensity`; then, as its kind has them, `position`, `direction`, `range`, `inner` and `outer` |
| model | `id`, `src`, `translation`, `rotation`, `scale` (three numbers), `pickable`, `cast_shadows` |
| shader | `source`, `params` (four arrays of four numbers) |

Its numbers are decimals to be rounded to binary32 as section 2 says.

## 8. An example

A chair twice its size that can be picked, under a dim ambient light, on black, seen from the usual
place with a field of view of 45 degrees by a camera that looks half a meter above the ground:

```
01                                     version 1
02 14                                  camera, 20 bytes
02 04 00 00 34 42                      fov_y: 45
0a 0c 00 00 00 00 00 00 00 3f 00 00 00 00  target: 0, 0.5, 0
04 09                                  light, 9 bytes
02 01 01                               kind: ambient
06 04 00 00 00 3f                      intensity: 0.5
06 1c                                  model, 28 bytes
02 05 63 68 61 69 72                   id: chair
04 0a 2f 63 68 61 69 72 2e 67 6c 62    src: /chair.glb
0a 04 00 00 00 40                      scale: 2 on every axis
0c 01 01                               pickable: yes
08 0c 00 00 00 00 00 00 00 00 00 00 00 00  background: 0, 0, 0
```

## 9. Versions and what may be added

A reader of version *N* reads every version from 1 to *N*, and a client says the highest one it reads
in its `Accept`. A server writes no scene in a higher version than the client reads; what it does
for a scene that needs one is its own affair (the older frame, or an error).

- **What an older reader may pass over** gets an odd tag and no new version: a record or a field
  without which the scene still says what it must. A tag that has had a meaning is never given
  another.
- **What an older reader must not miss** gets an even tag, or a new kind of light, or a wider limit or
  range, and a new version. The version at the head of a scene is the lowest one that has
  everything in it, so a scene that uses nothing new stays readable by everyone.

**A hash of a model's file.** Nothing in version 1 says which bytes an address must give: the
browser shows what the page's own server answers. A field with an odd tag in the model's record can
add the hash later, and a reader that knows the field would refuse a file that does not match it; a
reader that does not know it would show the file as today. No tag is given before a reader checks one.
