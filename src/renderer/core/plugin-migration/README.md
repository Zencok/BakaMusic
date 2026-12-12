# Plugin data migration

Moves application-owned data from a retired music provider to its explicitly selected V2 replacement. The plugin manager calls this after main persists the target pin and before main removes the old plugin file.

```ts
const ticket = await PluginManager.beginRetiredMigration(oldId, replacementId);
await migratePluginData(ticket.aliases);
await PluginManager.completeRetiredMigration(ticket.id, ticket.targetId);
```

The public `migratePluginData(aliases)` promise resolves only after the library, preferences, statistics and live player state have been updated. Matched entities use canonical `providerId`, entity kind and typed IDs; provider-owned payloads remain opaque. Failures propagate to the caller for retry with the same aliases. It uses existing Dexie stores, application services and player controls. `backup.ts` retains before-state snapshots in `pluginMigrationDB`; `model.ts` contains identity and collision rules; `persistence.ts` applies the library transaction. Startup replays validated completed migration tickets through `replay.ts`, recording completion in the current origin's IndexedDB only after all writes succeed. Package cleanup in another origin does not count as data migration. Missing, disabled or incompatible targets and ambiguous owners remain unresolved until a compatible choice is available.

Static declarations may use primitive expressions and preceding constants. If later script code prevents automatic verification of the final platform, the UI shows the declared platform in its confirmation dialog and passes it as the optional third `beginRetiredMigration` argument only after confirmation. Main requires an exact declaration match, rejects ambiguous owners, and pins both the source digest and target before granting aliases. Legacy code is never executed to identify or migrate it.

Validation: `npm run test:plugins` and `npm run smoke:package`. The packaged smoke clicks the migration UI against real IndexedDB and verifies the retained playlist and LX resolver.

The user can explicitly remove a retired installation after a failed partial migration. After main confirms removal, the UI calls `releaseSuspendedPluginMigrationForRemoval(targetId)`. It releases only an idle failed operation whose aliases all point to that target. Already migrated records, unmigrated records and the durable before-state snapshots remain available; removal neither rolls data back nor finishes the remaining data migration. An active operation or a different target cannot release the guards.

For installed providers, `installed.ts` exposes `isInstalledMigrationTarget` and `migrateInstalledPluginData`. The source and enabled target must both be providers with exactly the same canonical `sourceId`. Main persists a ticket that pins the two package digests before renderer data changes; completion clears the ticket while retaining both packages and their settings. Settings changes do not invalidate the ownership pin. A failed operation must retry with the original source and target. The same typed identity, collision handling, before-state backups and live-write guards apply.
