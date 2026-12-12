package io.seedpipe.tv;

import android.content.Context;
import android.widget.ScrollView;

/**
 * A vertical scroller whose fading edges cover its whole frame, padding included.
 *
 * <p>A plain ScrollView fades only the area inside its padding. With clipToPadding off, content
 * scrolled into the padding draws there at full strength, so the fade ends in a hard dark line
 * across whatever crosses it (a row of posters at the bottom of Home). Counting the padding as
 * the fade's offset moves the fade to the frame's edges, where nothing is drawn past it.
 */
final class EdgeFadeScrollView extends ScrollView {
    EdgeFadeScrollView(Context context) {
        super(context);
    }

    @Override
    protected boolean isPaddingOffsetRequired() {
        return true;
    }

    @Override
    protected int getLeftPaddingOffset() {
        return -getPaddingLeft();
    }

    @Override
    protected int getRightPaddingOffset() {
        return getPaddingRight();
    }

    @Override
    protected int getTopPaddingOffset() {
        return -getPaddingTop();
    }

    @Override
    protected int getBottomPaddingOffset() {
        return getPaddingBottom();
    }
}
