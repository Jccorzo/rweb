# Driving a page from a server in any language

A page can keep its logic on its server: the browser draws the first frame, sends up what the
user does, and applies what the server draws in answer. It does not know what language the page
is written in. This document takes someone who writes such a server through what it does and what
is left to choose. The bytes and the rules are in [`PROTOCOL.md`](PROTOCOL.md) (sections 3, 4 and
11), [`GUEST.md`](GUEST.md) (sections 2 to 4) and [`VIEW.md`](VIEW.md); where this document and
those disagree, those are right.

There are two such servers. The Rust one (`crates/rweb-server/src/pages.rs`) is the reference.
The TypeScript one ([`sdk/typescript`](../sdk/typescript/README.md), for Node) was written from
the documents and shares no code with it. `apps/rweb-browser/tests/node_driven.rs` takes the
browser through one page written for both, and sends both the requests no browser sends.

## 1. The parts

1. **A producer**: a tree described anew at each render becomes a snapshot the first time and a
   patch after that (`VIEW.md`, section 8). A server that only ever writes snapshots is valid
   too: a snapshot keeps the state of every control whose node id stays, so its ids must be
   stable from one render to the next.
2. **The page's stream**: the route header, the first frame, then a `SERVER_PAGE` frame with the
   token (`PROTOCOL.md`, section 4.10). The first frame is compressed for the rweb browser, and
   plain for a client that asks for that in its `Accept` (section 4.11): the wasm shell, which
   ordinary browsers run the page with, reads no other. What compresses a plain stream is a
   `Content-Encoding`, if any; what is ready of the stream must not wait in the compressor.
   The same `Accept` may name the level of the view vocabulary the client reads (section 1 there).
   From 7 on it takes the rows of a list as uses of templates (`VIEW.md`, section 20), here and in
   every answer. They are shorter and never needed: a server that sends none reads no level, and one
   that does keeps the level with the page, as no later request says it. Both servers here send them,
   by the same rule.
3. **A table of the pages that are open**, by token.
4. **The events path**, `POST /_rweb/page`: the checks, then the page, then the answer.
5. If any page changes with no event of its user: **held requests** on the same path (section 8).
   A server without them is whole; its pages show such a change at their next request.

It needs no WebAssembly, no server functions over HTTP and no JavaScript in the page. The tags
of elements, properties, events and commands come from `crates/rweb-view/vocabulary.json`:
generate them.

## 2. One exchange

The page has a counter, and the button that counts is node 4. The user clicks it:

```text
POST /_rweb/page HTTP/1.1
Host: 127.0.0.1:8080
Origin: http://127.0.0.1:8080
Content-Type: application/x-rweb-input
X-Rweb-Page: <the token>
X-Rweb-Seq: 1

04 03                                  events, 3 bytes:
   01 01 04                              click, 1 byte: node 4
```

The page adds one, renders, and what changed goes down:

```text
HTTP/1.1 200 OK
Content-Type: application/x-rweb-output
Cache-Control: no-store

02 14                                  output, 20 bytes:
   04 12                                 patch, 18 bytes:
      08 10                                text, 16 bytes:
         03                                  node 3
         43 6c 69 63 6b 65 64 20             "Clicked "
         31 20 74 69 6d 65 73                "1 times"
04 01                                  end, 1 byte:
   00                                    quiet: nothing of the page runs
```

`crates/rweb-view/vectors/` holds more of both directions: `05-events.json` and
`08-control-events.json` what comes up, `06-guest.json` the records around it and the page's
requests, `09-answers.json` answers.

## 3. An open page is a state machine

Give it one state and one place that moves it:

| State | What happens | Next |
|---|---|---|
| idle | the next request, the last one again, or a held one (section 8) | handling |
| idle | it was idle for too long, seen by the request that finds it or by a sweep | ended |
| idle | a new page needs its place, and no other was idle for longer | ended |
| idle | the stream of its load was given up before it named the page, so nobody has it | ended |
| handling | nothing of the page runs (and the answer to a held request has an output, or the page watches nothing), or the answer was open for as long as it may be, or holds as many outputs as it may | idle |
| handling | another request comes: the client gave this answer up | handling, with a new answer |
| handling | the connection is gone | idle |
| any | the page's code fails or refuses the user, a request breaks the exchange, the page is over a bound, the client leaves | ended |

An ended page is gone from the table, and its token means nothing any more. What the client
hears of the end depends on when it comes: in the open answer it is an `ended` record, and after
that every request is `410`.

Take the time from one clock that a test can set, compare it when a request looks the page up
(a sweep alone leaves a page open past its time), and have the sweep only free memory.

## 4. A request, step by step

```text
the method, the token's form, the origin, the number's form, the type    405 403 403 400 415
read the body, no more of it than the limit                              400 when it is cut short
find the page (one past its time ends here)                              410
the page's load came to the origin's host too                            403
the number is older than the last applied                                409
the number is ahead of the next, or the body was over the limit          200, ended: broken
the number is the last one again                                         200, a snapshot; the body is not applied
otherwise decode all of the body                                         200, ended: broken when it does not decode
remember the number, then apply the body in order                        200
```

The order is what makes a failure harmless: nothing of the page changes before the last line.
The number is remembered before the page's code runs, so code that fails halfway is not run
again by a retry. Between finding the page and moving it to handling nothing may wait, or two
requests can both find it idle.

A snapshot goes down for two reasons: the last number came again, or the body holds a `resync`
record (the client refused the last batch). Either way it takes the place of whatever waited to go
down, and every request of the page that still waits for the client's answer goes with it, under
its own number.

A page's code sees the headers and cookies of the request it runs for, never those of the load,
and never the token.

## 5. What is left to choose

| | Rust | TypeScript |
|---|---|---|
| Drawing when a request holds several events | once, after the last | after each, so that an event the one before it made impossible is dropped; still one batch |
| Code that takes its time | tasks run side by side | one handler at a time; events that come meanwhile wait for it, within a bound |
| A page that ends while no answer is open | forgotten: `410` | the same when its time is up or its place is taken; when its own code failed, the next answer says so |
| An answer the connection lost | the retry gets a snapshot | the next output is a snapshot, whatever request brings it |
| Work while the client is away | goes on; its output waits, within a bound | the same |
| A change nobody asked for yet (section 8) | the page draws it; its output waits, within a bound | the page is told once somebody asks |

Bounds are each server's own. Two have a lower end (`PROTOCOL.md`, section 11.2). The largest event
a browser sends is a form of `max_submit_bytes` (`VIEW.md`, section 4), and the records around it
need up to 64 bytes more; and one request may hold 2,048 events. A server that takes less ends the
page of a user who did nothing wrong. The Rust server has no bound on events but the view format's
(`max_ops` in one record); the TypeScript one stops at 2,048 unless it is told another number.

## 6. Easy to get wrong

- **A long list's `viewport`** says which rows the user is about to see (`VIEW.md`, section 16).
  Drop one for rows the list does not have as it is now, whatever it had when the browser asked:
  the browser asks again once it knows (`GUEST.md`, section 2). Answer the others by holding
  those rows at the next render, each with a `key`, and never by holding all of them: the reader
  refuses more than `max_list_rows`.
- **Newer events make older ones nothing.** Of the `value`s of one input, the `viewport`s of one
  list and the `timer`s of one timer in a request, or waiting for a handler, run the handler for the
  newest alone, in the place of the first (`VIEW.md`, section 14, "What waits to be sent"). A
  browser sends no two; a client that sends 2,048 would otherwise have a page load as many screens
  of rows. An answer keeps its place among them: that a timer is done comes after its last `timer`.
- **The origin check** compares `Origin` with the request's own `Host`. Behind a proxy that
  rewrites `Host` every click is refused: have it pass the browser's on.
- **An answer comes in parts.** Send each output when the page makes it. A proxy or a middleware
  that holds a response back until it is whole, or compresses it without flushing, holds the
  page back for as long as its code runs.
- **A body that is refused has to go somewhere.** A server that answers and closes while the client
  still sends resets the connection, and the answer is lost with it. Read on and throw away what
  comes, or close only what you write.
- **HTTP servers have timeouts of their own**, on a connection where nothing moves. They must be
  longer than an answer may stay open: 25 seconds for a held one, and a proxy in front the same.
- **A client that goes away** in the middle of an answer is ordinary. The page stays, idle, for
  the retry.
- **A load that was written and never read** leaves a page nobody has, and the server does not learn
  of it: the page lives until it was idle for too long, or a new one needs its place. A write that
  succeeds says that the operating system took the bytes, and a proxy in front of the server takes
  them all whether or not its client does. The connection's close says as little: a browser closes
  the connection of a page it read, and goes on showing it. Ending the page at either would answer
  `410` to a user who is still reading. What does tell is a connection that is gone before the last
  bytes were handed over: end the page then, unless a request for it came. (An HTTP library that
  buffers says so later or not at all: of the servers here, the TypeScript one hears of bytes the
  operating system did not take, and the Rust one only of those its HTTP library did not.)
- **Several processes.** A page lives in the memory of one. The requests of a page must reach the
  process that loaded it; one that reaches another gets `410`, and the browser loads the page
  again, once.
- **The token** is a secret of its client. Leave it out of access logs (it is in a header, where
  many loggers do not look), out of error messages and out of what the page's code is given.
- **A control's value** is the user's until the page hears of it. Write one with the edit count
  the page last saw, and keep a report that no handler of the page is for out of your tree: taken
  in, it makes the page's next batch undo what the user did. `PROTOCOL.md`, section 11.8, lists
  what that asks of a server; `VIEW.md`, section 14, is the browser's side.
- **What the page declares** and the browser carries out (`VIEW.md`, section 17) asks nothing more of
  a server. A key it bound comes as the click it stands for, and the `value` of an input with a quiet
  time comes later and less often. A disclosure's `change` comes only when it has a `report`. A dialog,
  popover or menu (section 18) is what a disclosure toggles: opening, walking and closing one is no
  request, and the button or item that does something in one is a `click` as anywhere.
- **A timer** (`GUEST.md`, section 4) is how a page is called at a time it chose, when nobody does anything
  (what changes on the server is section 8's). The page asks for it with a `start_timer` request in an
  answer, a held request's too, and each time it comes the browser makes an events request with a `timer`
  event that names it; like a click's, that ends a held request. A client that runs none answers `unsupported`: draw the page so that it is
  right without. Its answer comes once, when it is over, so do not hold the page open for it as for a
  `call`, and drop a `timer` event for one that is stopped or done. A page out of sight has none of its
  calls made, so it makes no request, and may expire like any idle page: the browser then loads it again.

## 7. Checking one

Run the conformance vectors in both directions. Then the exchanges:
`crates/rweb-protocol/vectors/server-driven.json` holds requests, byte for byte, and what a server
answers to each. Some are what a browser sends, most are what none does. It is data, for a test in
any language:

1. Write the page it describes (`page`: what it shows, what its handlers do, the ids of its
   nodes), and start the server on a port.
2. Take one exchange at a time, each as a new client. Send the requests of its `steps` as they are
   written, over HTTP/1.1, each when the answer before it is over. The first loads the page;
   `{token}` in the others is the token that its `SERVER_PAGE` frame named.
3. Hold each answer against its `status`, `headers` and `records`, its patches against `untouched`,
   and the client's tree (the first frame, then every batch, in order) against `shows` and `lacks`.
4. If pages of the server change with no event, do the same for `watched`, the last part of the file,
   with a second page. Its exchanges have two clients, and answers that stay open while other
   requests are answered.

The file's `about` says what each part means. It covers the numbers of requests, an answer that is
lost, a body cut short, each check of section 4 failed alone and with another, origins and hosts,
bodies over the limit or that do not decode, events the page does not take, a form, the rows of a
long list, a disclosure the page hears of once, controls no handler hears of, a user who is
refused, and the leave; and of held requests, the change that ends one, what a second one, an event
and a leave do to it, each check failed, a wrong number, an answer that is lost and one that nobody
reads. It leaves out an answer that stays open because the page works (`busy`, a request that comes
meanwhile), what a page asks of the browser, time (a page that expires, a held request that nothing
ends, how often a page may draw), the table's bound, a load given up before its end, and a page
whose code fails. Its page hears of no control but a form's text input and a disclosure: a `value` a
handler hears, a switch, a choice and a timer are left out too. Check those with pages of your own
and a clock the test sets.

`apps/rweb-browser/tests/node_driven.rs` runs the file against both servers here, and takes a
browser tab through the same page. Last, open the page in the desktop browser.

## 8. A page that changes by itself

Nothing comes down that no request asked for. For a page whose state changes with no event of its
user, the client leaves a request with the server, which answers it when the page has drawn
(`PROTOCOL.md`, section 11.9). It is long polling, and works wherever a `POST` does: no other
protocol, no stream that must be kept alive, and nothing on it but what the answers to events have.

What the server adds to sections 3 and 4:

1. **It says that the page watches**: `busy` in the `SERVER_PAGE` frame, and the record `watching`
   before the `end` of each answer for as long as it does.
2. **It counts** the outputs it put into answers since the last events request it applied. An events
   request and the answer to a retry start the count at 0.
3. **It takes a request with `X-Rweb-Wait`.** The checks of section 4 stay in their order, and there
   is no body:

```text
the method, the token's form, the origin, the form of the two headers    405 403 403 400
find the page (one past its time ends here)                              410
the page's load came to the origin's host too                            403
the number is older than the last applied                                409
the number is ahead of it, or nothing was applied yet                    200, ended: broken
X-Rweb-Taken is not the count                                            200, a snapshot first; the count goes on from the header's
otherwise                                                                200, what waited goes first
```

   The answer's status and headers go out at once. It ends when an output is in it and nothing of the
   page runs, at once when the page neither watches nor works, and with nothing in it when nothing
   happened for a while. Together with what it may still take after the first output that is at most
   25 seconds: the Rust server and the TypeScript one wait 20, then at most 3 more.
4. **It lets go of the held answer** when any other request comes for the page, a leave among them:
   its body stops, with no last record. (A page that fails or refuses meanwhile says `ended` in it,
   as in any other answer.) This is the one place where a request finds an answer open as a
   matter of course, so it is one more reason to have one place that moves the page.
5. **It compares `X-Rweb-Taken` on events requests too**, when the header is there: another number than
   the count means that an output was on its way when the client gave the held answer up. The body
   is applied all the same, and the answer has a snapshot.

A held request that is lost, comes twice or comes late changes nothing, because it carries nothing
but the client's place. That is also all there is to a connection that drops: the client asks again
from its place, and the two numbers say whether it gets what waited or a snapshot.

**What waits is bounded.** Nobody may ask for a long time, while the page goes on changing. Keep what
it draws up to a bound and owe a snapshot past it, or tell the page's code of a change only when
somebody asks, as the TypeScript server does; the client sees no difference. A page that is held is
in use; one that nobody asks for any more expires like any other, and what it watched must be let go
of then.

**How often is bounded.** A page that draws at each of a thousand changes a second would be a thousand
answers. Let it draw of its own accord at intervals (50 milliseconds in both servers), and draw the
state as it is by then. What the user does never waits for that.

**What it costs.** Each page that is shown and watches keeps one connection, and one request, open.
A browser speaking HTTP/1.1 opens few connections to one host (often six), so a user with more pages
in front than that, in windows side by side, waits; over HTTP/2, which a proxy in front can speak,
they share one. A page in a background tab leaves nothing with the server: its last held request
ends by itself, the page is then idle, and when the user comes back the client asks again.

**What it is written with** is the server's own. The page's code should say what it watches and
nothing of requests: `rweb::watch` around whatever future tells of the change in Rust
([`SERVER.md`](SERVER.md), "Changes with no event"), `watch` in a TypeScript page
([`sdk/typescript`](../sdk/typescript/README.md)).

## 9. What this is not

In an ordinary browser such a page is its HTML first frame, and nothing on it responds to input,
unless the HTML loads the wasm shell ([`WEB.md`](WEB.md)). The shell then does what the desktop
browser does, by the same code, over the same requests: the server needs nothing more in the
exchange, only the shell's files and the boot data that says it runs the page (`PROTOCOL.md`,
sections 3.2 and 3.3). The HTML of both servers loads it, when they are given the shell's files.
