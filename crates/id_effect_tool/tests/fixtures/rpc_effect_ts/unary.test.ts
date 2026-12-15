import assert from "node:assert/strict";

import { Effect, Layer, Schema } from "effect";
import { FetchHttpClient, HttpClient, HttpClientRequest } from "effect/http";
import { RpcClient, RpcSerialization } from "effect/rpc";

import { Api, CatalogV1ProductInput } from "./rpc.generated.ts";

const origin = Deno.args[0];
const url = `${origin}/native-rpc`;

const protocol = (staff = false) =>
  RpcClient.layerProtocolHttp({
    url,
    transformClient: HttpClient.mapRequest(HttpClientRequest.setHeaders({
      "x-rpc": "1",
      ...(staff ? { "x-staff": "yes" } : {}),
    })),
  }).pipe(Layer.provide([FetchHttpClient.layer, RpcSerialization.layerJson]));

type Equal<A, B> = (<T>() => T extends A ? 1 : 2) extends
  (<T>() => T extends B ? 1 : 2) ? true
  : false;
type Assert<T extends true> = T;

Deno.test("a generated RPC group types calls and receives Rust values and errors", async () => {
  assert.ok(Schema.is(CatalogV1ProductInput)({ id: 1 }));
  assert.ok(Schema.is(CatalogV1ProductInput)({ id: 1, note: null }));
  assert.ok(!Schema.is(CatalogV1ProductInput)({ id: 2 ** 31 }));

  await Effect.runPromise(
    Effect.scoped(Effect.gen(function* () {
      const client = yield* RpcClient.make(Api);
      const product = client["Catalog.product"];
      const lookup = product({ id: 1 });
      type _Input = Assert<Equal<Parameters<typeof product>[0]["id"], number>>;
      type _OptionalInput = Assert<
        Equal<Parameters<typeof product>[0]["note"], string | null | undefined>
      >;
      type _Output = Assert<
        Equal<Effect.Success<typeof lookup>["price"]["cents"], number>
      >;
      type _NotFound = Extract<
        Effect.Error<typeof lookup>,
        { readonly _tag: "NotFound" }
      >;
      type _ErrorFields = Assert<Equal<_NotFound["id"], number>>;

      assert.deepEqual(yield* lookup, {
        id: 1,
        price: { cents: 100 },
        note: null,
      });
      assert.deepEqual(yield* product({ id: 1, note: "gift" }), {
        id: 1,
        price: { cents: 100 },
        note: "gift",
      });

      const caught = yield* product({ id: 9 }).pipe(
        Effect.catchTag(
          "NotFound",
          ({ id }) => Effect.succeed({ missingId: id }),
        ),
      );
      assert.deepEqual(caught, { missingId: 9 });

      const rejected = yield* Effect.flip(client["Catalog.restock"](null, {
        headers: { "x-staff": "yes" },
      }));
      assert.equal(rejected._tag, "RpcClientError");
    })).pipe(Effect.provide(protocol()), Effect.timeout("10 seconds")),
  );

  await Effect.runPromise(
    Effect.scoped(Effect.gen(function* () {
      const client = yield* RpcClient.make(Api);
      const restock = client["Catalog.restock"](null);
      type _NullResult = Assert<Equal<Effect.Success<typeof restock>, null>>;
      assert.equal(yield* restock, null);
    })).pipe(Effect.provide(protocol(true)), Effect.timeout("10 seconds")),
  );
});

Deno.test("raw native requests retain string IDs and require the HTTP guard header", async () => {
  const request = {
    _tag: "Request",
    id: "raw-invalid-input",
    tag: "Catalog.product",
    payload: { id: "one" },
    headers: [["x-rpc", "1"]],
  };
  const body = JSON.stringify(request);
  const rejected = await fetch(`${url}/`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body,
  });
  assert.equal(rejected.status, 403);
  await rejected.body?.cancel();

  const response = await fetch(`${url}/`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-rpc": "1" },
    body,
  });
  assert.equal(response.status, 200);
  const envelopes = await response.json();
  assert.equal(envelopes.length, 1);
  const [envelope] = envelopes;
  assert.equal(envelope._tag, "Exit");
  assert.equal(envelope.requestId, request.id);
  assert.equal(envelope.exit._tag, "Failure");
  const [reason] = envelope.exit.cause;
  assert.equal(reason._tag, "Fail");
  assert.equal(reason.error._tag, "InvalidInput");
  assert.equal(reason.error.issues[0].path, "/id");
});
