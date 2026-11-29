/**
 * The zombots part of a bot map definition: windows (for the zombie climb
 * nav), sliding doors (shut ones are walls until the think frame lists them
 * open), and the mode flag. The server's `buildBotMapDefinition`
 * (`frame.ts`) and the singleplayer thinker (`client/src/game/zombots/
 * zombotsLocalThink.ts`) both spread this, so the brain sees one map shape
 * online and offline (notes/zombots.md step 38). Arena maps with no windows
 * or doors get nothing.
 *
 * Kept apart from `frame.ts` (and on a relative import) so the client can
 * use it without the server Player / MapCollision graph.
 */
import type { BotMapDefinition } from "../engine/model/index.ts";
import { SLIDING_DOOR_COST } from "../../shared/world/slidingDoors.ts";

type Vec2 = { x: number; z: number };

/** The map fields read here (server and client map types both fit). */
export type ZombotsBotMapSource = {
  windows?: readonly { id: string; wallId: string; center: Vec2 }[];
  doors?: readonly { id: string; wallId: string; center: Vec2; cost?: number }[];
  mirrorMode?: string;
  spawnCorner?: 0 | 1 | 2 | 3;
};

export function zombotsBotMapFields(
  map: ZombotsBotMapSource,
): Pick<BotMapDefinition, "windows" | "doors" | "mirrorMode" | "spawnCorner"> {
  const windows = map.windows ?? [];
  const doors = map.doors ?? [];
  return {
    ...(windows.length > 0
      ? {
        windows: windows.map((win) => ({
          id: win.id,
          wallId: win.wallId,
          center: { x: win.center.x, z: win.center.z },
        })),
      }
      : {}),
    ...(doors.length > 0
      ? {
        doors: doors.map((door) => ({
          id: door.id,
          wallId: door.wallId,
          center: { x: door.center.x, z: door.center.z },
          cost: door.cost ?? SLIDING_DOOR_COST,
        })),
      }
      : {}),
    ...(map.mirrorMode === "zombots"
      ? {
        mirrorMode: "zombots" as const,
        spawnCorner: map.spawnCorner ?? 0,
      }
      : {}),
  };
}
