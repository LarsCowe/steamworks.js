import type * as Native from "../client";

// This is the application-facing declaration contract, not a copy of generated
// output. Compile against the freshly generated client.d.ts with strict mode.
type Request = {
    scope: "global" | "friends" | "aroundUser";
    start: number;
    end: number;
};
type Entry = {
    steamId: bigint;
    globalRank: number;
    score: number;
    details: readonly number[];
};
type UploadResult = {
    changed: boolean;
    score: number;
    globalRank: number;
    previousGlobalRank: number;
};

declare const api: typeof Native.leaderboard;
declare const generatedRequest: Native.leaderboard.DownloadRequest;

export const findBoard: (name: string) => Promise<{ handle: bigint; entryCount: number } | null> = api.find;
export const downloadEntries: (handle: bigint, request: Request) => Promise<readonly Entry[]> = api.download;
export const uploadScore: (handle: bigint, score: number, details: readonly number[]) => Promise<UploadResult> = api.upload;
export const personaName: (id: bigint) => string | null = api.personaName;
export const requestUserInformation: (id: bigint) => boolean = api.requestUserInformation;
export const requestScope: Request["scope"] = generatedRequest.scope;
