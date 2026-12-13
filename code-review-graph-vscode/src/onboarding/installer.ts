import * as vscode from 'vscode';
import { CliWrapper } from '../backend/cli';

const nativeInstructions = vscode.Uri.parse('https://github.com/woud420/code-review-graph/blob/main/docs/operations/native-installation.md');

export class Installer {
    constructor(private cli: CliWrapper) {}

    /**
     * Check whether the backend is installed and prompt the user if it is not.
     *
     * @returns `true` if the backend is installed (or was just installed
     *          successfully), `false` if the user dismissed the prompt or
     *          installation failed.
     */
    async checkAndPrompt(): Promise<boolean> {
        const installed = await this.cli.isInstalled();
        if (installed) {
            return true;
        }

        const selection = await vscode.window.showInformationMessage(
            'Code Review Graph backend is not installed.',
            'Install Now',
            'Manual Instructions',
            'Dismiss',
        );

        if (selection === 'Install Now') {
            return this.autoInstall();
        }

        if (selection === 'Manual Instructions') {
            await vscode.env.openExternal(nativeInstructions);
            return false;
        }

        // Dismissed
        return false;
    }

    async autoInstall(): Promise<boolean> {
        const result = await this.cli.installBackend();
        if (result.success && await this.cli.isInstalled()) {
            void vscode.window.showInformationMessage('Code Review Graph is installed.');
            return true;
        }

        const message = result.success
            ? 'Cargo installed the backend. Add its bin directory to PATH or set codeReviewGraph.cliPath.'
            : `Could not install the native backend with Cargo. ${result.stderr}`;
        if (await vscode.window.showErrorMessage(message, 'Installation instructions')) {
            await vscode.env.openExternal(nativeInstructions);
        }
        return false;
    }
}
