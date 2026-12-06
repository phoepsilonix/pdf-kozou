// Copyright (C) 2026 Masato TOYOSHIMA <phoepsilonix at gmail dot com>
// SPDX-License-Identifier: AGPL-3.0-or-later
// -------------------------------------------------------------------------

// src/store/useDiagLogStore.ts
// 診断ログ画面の開閉。メニューのボタン (DiagLogControl) は、メニューが閉じると
// 一緒に消えてしまうため、画面 (DiagLogModal) は App 直下に1つだけ置き、
// ボタンはこのストアの open を立てるだけにする。

import { create } from "zustand";

interface DiagLogState {
  open: boolean;
  show: () => void;
  hide: () => void;
}

export const useDiagLogStore = create<DiagLogState>((set) => ({
  open: false,
  show: () => set({ open: true }),
  hide: () => set({ open: false }),
}));
