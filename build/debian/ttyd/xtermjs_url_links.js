/*
 * Copyright (C) 2026 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

/**
 * MultiLineUrlLinkProvider & AGY Link Provider for ttyd (xterm.js)
 * Bug: b/538156799
 *
 * NOTE: This file (xtermjs_url_links.js) is the human-readable source of truth
 * for code reviews, maintenance, and future upstream submission to ttyd.
 * The build script (cross-build.sh) runs generate_patch.py to compile this file
 * into xtermjs_url_links.patch automatically during the build.
 */
(function() {
    const EVENT_ATTACH_DELAY_MS = 500;
    const MAX_ACTIVE_LINKS_CACHE = 50;

    class MultiLineUrlLinkProvider {
        constructor(terminal) {
            this._terminal = terminal;
            this._activeLinks = [];
            this._disposed = false;

            this._checkAndOpenLink = (e) => {
                if (this._disposed) return;
                try {
                    const core = this._terminal._core;
                    if (!core || !core._mouseService) return;

                    const coords = core._mouseService.getCoords(
                        e,
                        this._terminal.element,
                        core._bufferService.cols,
                        core._bufferService.rows
                    );
                    if (!coords) return;

                    const clickX = coords[0];
                    const clickY = coords[1] + core._bufferService.buffer.ydisp;

                    let matchedUrl = null;
                    for (const linkObj of this._activeLinks) {
                        const startCell = (linkObj.range.start.y - 1) * core._bufferService.cols + (linkObj.range.start.x - 1);
                        const endCell = (linkObj.range.end.y - 1) * core._bufferService.cols + (linkObj.range.end.x - 1);
                        const currentCell = (clickY - 1) * core._bufferService.cols + (clickX - 1);

                        if (currentCell >= startCell && currentCell <= endCell) {
                            matchedUrl = linkObj.text;
                            break;
                        }
                    }

                    if (!matchedUrl) {
                        const scanned = this._getLinkAtLine(clickY);
                        if (scanned) {
                            const startCell = (scanned.range.start.y - 1) * core._bufferService.cols + (scanned.range.start.x - 1);
                            const endCell = (scanned.range.end.y - 1) * core._bufferService.cols + (scanned.range.end.x - 1);
                            const currentCell = (clickY - 1) * core._bufferService.cols + (clickX - 1);
                            if (currentCell >= startCell && currentCell <= endCell) {
                                matchedUrl = scanned.text;
                            }
                        }
                    }

                    if (matchedUrl) {
                        console.log('MultiLineUrlLinkProvider: Opening link via window.location.href');
                        window.location.href = matchedUrl;
                    }
                } catch (err) {
                    // Ignore non-terminal click errors
                }
            };

            this._timerId = setTimeout(() => {
                if (this._disposed) return;
                window.addEventListener('click', this._checkAndOpenLink, true);
                window.addEventListener('touchend', this._checkAndOpenLink, true);
            }, EVENT_ATTACH_DELAY_MS);
        }

        dispose() {
            this._disposed = true;
            if (this._timerId) {
                clearTimeout(this._timerId);
                this._timerId = null;
            }
            window.removeEventListener('click', this._checkAndOpenLink, true);
            window.removeEventListener('touchend', this._checkAndOpenLink, true);
            this._activeLinks = [];
        }

        _getLinkAtLine(bufferLineNumber) {
            const buffer = this._terminal.buffer.active;
            const lineCount = buffer.length;
            const lineIndex = bufferLineNumber - 1;
            if (lineIndex < 0 || lineIndex >= lineCount) return null;

            let startLineIdx = lineIndex;
            while (startLineIdx > 0 && buffer.getLine(startLineIdx) && buffer.getLine(startLineIdx).isWrapped) {
                startLineIdx--;
            }

            const segments = [];
            let endLineIdx = startLineIdx;
            let fullText = '';

            while (endLineIdx < lineCount) {
                const line = buffer.getLine(endLineIdx);
                if (!line) break;
                const lineText = line.translateToString(true);

                if (endLineIdx === startLineIdx) {
                    segments.push({ lineIdx: endLineIdx, text: lineText, leadingSpaces: 0 });
                    fullText += lineText;
                } else if (line.isWrapped) {
                    segments.push({ lineIdx: endLineIdx, text: lineText, leadingSpaces: 0 });
                    fullText += lineText;
                } else if (/^[ \t]+[A-Za-z0-9-._~:/?#[\]@!$&'()*+,;%=]+/.test(lineText)) {
                    const match = /^[ \t]+([A-Za-z0-9-._~:/?#[\]@!$&'()*+,;%=]+)/.exec(lineText);
                    if (match) {
                        const leadingSpaces = match[0].length - match[1].length;
                        segments.push({ lineIdx: endLineIdx, text: match[1], leadingSpaces: leadingSpaces });
                        fullText += match[1];
                    } else break;
                } else break;

                endLineIdx++;
            }

            const urlMatch = /https?:\/\/[^\s>\"\'\)]+/.exec(fullText);
            if (!urlMatch) return null;

            let reconstructedUrl = urlMatch[0].replace(/[.,;)]+$/, '');
            const rawMatchLen = reconstructedUrl.length;
            const startCharIdx = urlMatch.index;
            const endCharIdx = startCharIdx + rawMatchLen;

            // Map string character index in fullText to xterm { x, y } coordinates with wide character support
            const mapOffsetToCoord = (targetOffset, isEnd = false) => {
                let currentOffset = 0;
                for (const seg of segments) {
                    const segLen = seg.text.length;
                    if (targetOffset <= currentOffset + segLen) {
                        const charIdxInSeg = targetOffset - currentOffset;
                        const bufferLine = buffer.getLine(seg.lineIdx);

                        let cellCol = seg.leadingSpaces;
                        if (bufferLine) {
                            let charCount = 0;
                            for (let c = seg.leadingSpaces; c < bufferLine.length && charCount < charIdxInSeg; c++) {
                                const cell = bufferLine.getCell(c);
                                if (!cell) break;
                                const width = cell.getWidth();
                                if (width === 0) continue; // Skip continuation cell of wide char
                                const chars = cell.getChars();
                                charCount += chars.length;
                                cellCol += width;
                                if (charCount >= charIdxInSeg) break;
                            }
                            if (charCount < charIdxInSeg) {
                                cellCol += (charIdxInSeg - charCount);
                            }
                        } else {
                            cellCol += charIdxInSeg;
                        }

                        return {
                            x: Math.max(1, cellCol + (isEnd ? 0 : 1)),
                            y: seg.lineIdx + 1
                        };
                    }
                    currentOffset += segLen;
                }
                const lastSeg = segments[segments.length - 1];
                return {
                    x: Math.max(1, lastSeg.text.length + lastSeg.leadingSpaces + (isEnd ? 0 : 1)),
                    y: lastSeg.lineIdx + 1
                };
            };

            const startCoord = mapOffsetToCoord(startCharIdx, false);
            const endCoord = mapOffsetToCoord(endCharIdx, true);

            return {
                range: { start: startCoord, end: endCoord },
                text: reconstructedUrl,
                activate: (event, text) => {
                    console.log('MultiLineUrlLinkProvider: Opening link via window.location.href');
                    window.location.href = text;
                }
            };
        }

        provideLinks(bufferLineNumber, callback) {
            const linkData = this._getLinkAtLine(bufferLineNumber);
            if (!linkData) {
                callback(undefined);
                return;
            }

            if (bufferLineNumber >= linkData.range.start.y && bufferLineNumber <= linkData.range.end.y) {
                console.log('MultiLineUrlLinkProvider: Reconstructed link found');
                if (!this._activeLinks.some(l => l.text === linkData.text && l.range.start.y === linkData.range.start.y)) {
                    this._activeLinks.push(linkData);
                    if (this._activeLinks.length > MAX_ACTIVE_LINKS_CACHE) this._activeLinks.shift();
                }
                callback([linkData]);
                return;
            }
            callback(undefined);
        }
    }

    window.MultiLineUrlLinkProvider = MultiLineUrlLinkProvider;
})();
